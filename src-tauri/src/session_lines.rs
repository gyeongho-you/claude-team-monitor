// 계속 뒤에 덧붙는 세션 기록 파일(JSONL)을 이어 읽는 도구. 세션 파일은 수백 MB까지 커지므로(실측 165~227MB) 3초마다 전체를 다시 읽지 않고
// 지난번에 읽은 곳부터 추가된 줄만 읽는다. 파일이 줄거나 다른 내용으로 바뀐 것과, 마지막 줄이 아직 쓰이는 중인 것도 여기서 판단한다.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// 같은 파일인지 확인할 때 비교하는 앞부분·읽은 곳 바로 앞의 길이.
const HEAD_BYTES: u64 = 1024;
const MARK_BYTES: u64 = 256;

#[derive(Debug, PartialEq)]
pub(crate) enum ReadOutcome {
    /// 지난번과 똑같다(줄을 하나도 넘기지 않았다).
    Unchanged,
    /// 새로 완성된 줄을 넘겼다.
    Advanced,
    /// 파일이 줄었거나 다른 내용으로 바뀌었다 — 지금까지 모은 것을 버리고 새 커서로 처음부터 읽어야 한다.
    Replaced,
}

pub(crate) struct LineCursor {
    /// 줄바꿈까지 끝난 줄만 읽은 것으로 친다.
    offset: u64,
    seen: Option<(SystemTime, u64)>,
    head: Vec<u8>,
    mark: Vec<u8>,
    partial: String,
}

fn read_at(f: &mut std::fs::File, at: u64, len: u64) -> std::io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at))?;
    let mut buf = Vec::new();
    f.take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

impl LineCursor {
    /// `offset`은 줄이 시작하는 위치여야 한다.
    pub(crate) fn starting_at(offset: u64) -> Self {
        Self { offset, seen: None, head: Vec::new(), mark: Vec::new(), partial: String::new() }
    }

    /// 아직 줄바꿈이 없는 마지막 줄(쓰는 중이거나, 줄바꿈 없이 끝난 파일). 다음에 다시 읽는다.
    pub(crate) fn partial(&self) -> &str {
        &self.partial
    }

    pub(crate) fn read_new(&mut self, file: &Path, on_line: &mut dyn FnMut(&str)) -> std::io::Result<ReadOutcome> {
        let mut f = std::fs::File::open(file)?;
        let meta = f.metadata()?;
        let now = (meta.modified()?, meta.len());
        if self.seen == Some(now) {
            return Ok(ReadOutcome::Unchanged);
        }
        let len = now.1;
        if self.seen.is_some() {
            let same = len >= self.offset
                && read_at(&mut f, 0, self.head.len() as u64)? == self.head
                && read_at(&mut f, self.offset - self.mark.len() as u64, self.mark.len() as u64)? == self.mark;
            if !same {
                return Ok(ReadOutcome::Replaced);
            }
        }
        // 읽는 동안에도 파일이 자라므로, 처음에 본 크기까지만 읽는다.
        f.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::with_capacity(1024 * 1024, (&mut f).take(len.saturating_sub(self.offset)));
        self.partial.clear();
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = reader.read_until(b'\n', &mut buf)?;
            if n == 0 {
                break;
            }
            if buf.last() == Some(&b'\n') {
                self.offset += n as u64;
                on_line(String::from_utf8_lossy(&buf).trim_end());
            } else {
                self.partial = String::from_utf8_lossy(&buf).into_owned();
            }
        }
        drop(reader);
        self.head = read_at(&mut f, 0, HEAD_BYTES.min(self.offset))?;
        let mark_len = MARK_BYTES.min(self.offset);
        self.mark = read_at(&mut f, self.offset - mark_len, mark_len)?;
        self.seen = Some(now);
        Ok(ReadOutcome::Advanced)
    }
}

/// (마지막으로 쓴 순번, 읽던 상태)
type ReaderSlot<T> = (u64, Arc<Mutex<T>>);

/// 파일별로 읽던 상태를 기억한다. 같은 파일을 동시에 요청하면 뒤의 요청은 앞의 읽기가 끝나기를 기다렸다가 추가분만 읽는다.
/// 오래 안 쓴 것부터 버려 `cap`개까지만 둔다.
pub(crate) struct ReaderCache<T> {
    cap: usize,
    inner: Mutex<(u64, HashMap<PathBuf, ReaderSlot<T>>)>,
}

impl<T: Default> ReaderCache<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Self { cap, inner: Mutex::new((0, HashMap::new())) }
    }

    pub(crate) fn get(&self, file: &Path) -> Arc<Mutex<T>> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 += 1;
        let tick = guard.0;
        if let Some(slot) = guard.1.get_mut(file) {
            slot.0 = tick;
            return slot.1.clone();
        }
        if guard.1.len() >= self.cap {
            if let Some(oldest) = guard.1.iter().min_by_key(|(_, (used, _))| *used).map(|(p, _)| p.clone()) {
                guard.1.remove(&oldest);
            }
        }
        let fresh = Arc::new(Mutex::new(T::default()));
        guard.1.insert(file.to_path_buf(), (tick, fresh.clone()));
        fresh
    }
}

/// `pos` 이후 처음 시작하는 줄의 위치(파일 맨 앞이면 0, 더 없으면 `len`).
pub(crate) fn next_line_start(file: &Path, pos: u64, len: u64) -> std::io::Result<u64> {
    if pos == 0 {
        return Ok(0);
    }
    let mut f = std::fs::File::open(file)?;
    f.seek(SeekFrom::Start(pos))?;
    let mut skipped = Vec::new();
    let n = BufReader::new(f.take(len.saturating_sub(pos))).read_until(b'\n', &mut skipped)? as u64;
    Ok(pos + n)
}

const BACKWARD_CHUNK: u64 = 4 * 1024 * 1024;

/// `end`(줄 시작 위치)에서 앞으로 거슬러 올라가며 `wanted`에 맞는 마지막 줄을 찾아 그 시작 위치를 돌려준다. `limit` 바이트까지만 본다.
pub(crate) fn find_line_backwards(file: &Path, end: u64, limit: u64, wanted: &dyn Fn(&str) -> bool) -> std::io::Result<Option<u64>> {
    let mut f = std::fs::File::open(file)?;
    let floor = end.saturating_sub(limit);
    let mut pos = end;
    let mut carry: Vec<u8> = Vec::new(); // 이미 읽은 뒤쪽 조각에서, 시작 부분이 아직 안 읽힌 줄
    while pos > floor {
        let start = pos.saturating_sub(BACKWARD_CHUNK).max(floor);
        let mut buf = read_at(&mut f, start, pos - start)?;
        buf.append(&mut carry);
        // 조각의 첫 줄은 앞부분이 잘렸을 수 있으므로 다음 조각과 이어 붙여 본다.
        let first_full = if start == 0 { 0 } else { buf.iter().position(|b| *b == b'\n').map_or(buf.len(), |i| i + 1) };
        let mut line_end = buf.len();
        while line_end > first_full {
            let line_start = buf[first_full..line_end - 1].iter().rposition(|b| *b == b'\n').map_or(first_full, |i| first_full + i + 1);
            if wanted(String::from_utf8_lossy(&buf[line_start..line_end]).trim_end()) {
                return Ok(Some(start + line_start as u64));
            }
            line_end = line_start;
        }
        buf.truncate(first_full);
        carry = buf;
        pos = start;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ctm_test_lines_{tag}_{}.jsonl", uuid::Uuid::new_v4()))
    }

    fn read(cursor: &mut LineCursor, file: &Path) -> (ReadOutcome, Vec<String>) {
        let mut out = Vec::new();
        let r = cursor.read_new(file, &mut |l| out.push(l.to_string())).unwrap();
        (r, out)
    }

    fn append(file: &Path, text: &str) {
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(file).unwrap().write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn only_appended_lines_are_read_and_an_unfinished_line_waits() {
        let p = temp_file("append");
        std::fs::write(&p, "하나\n둘\n셋의 앞").unwrap();
        let mut c = LineCursor::starting_at(0);
        assert_eq!(read(&mut c, &p), (ReadOutcome::Advanced, vec!["하나".to_string(), "둘".to_string()]));
        assert_eq!(c.partial(), "셋의 앞");
        assert_eq!(read(&mut c, &p).0, ReadOutcome::Unchanged);
        append(&p, "부분\n넷\n");
        assert_eq!(read(&mut c, &p).1, vec!["셋의 앞부분".to_string(), "넷".to_string()], "쓰던 줄은 완성된 뒤 한 번만 나온다");
        assert_eq!(c.partial(), "");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_shrunken_or_replaced_file_is_detected() {
        let p = temp_file("replace");
        std::fs::write(&p, "aaaa\nbbbb\n").unwrap();
        let mut c = LineCursor::starting_at(0);
        read(&mut c, &p);
        std::fs::write(&p, "aaaa\n").unwrap();
        assert_eq!(read(&mut c, &p).0, ReadOutcome::Replaced, "줄어든 파일");
        std::fs::write(&p, "zzzz\nbbbb\n그리고 더 긴 다른 내용\n").unwrap();
        assert_eq!(read(&mut c, &p).0, ReadOutcome::Replaced, "더 길지만 내용이 다른 파일");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn searching_backwards_finds_the_last_match_across_chunk_boundaries() {
        let p = temp_file("backward");
        let filler = format!("{}\n", "x".repeat(BACKWARD_CHUNK as usize / 3 * 2));
        let text = format!("표시 1\n{filler}표시 2 {}\n{filler}{filler}", "가".repeat(1000));
        std::fs::write(&p, &text).unwrap();
        let end = text.len() as u64;
        let found = find_line_backwards(&p, end, end, &|l| l.starts_with("표시")).unwrap();
        assert_eq!(found, text.find("표시 2").map(|i| i as u64));
        let first = find_line_backwards(&p, found.unwrap(), end, &|l| l.starts_with("표시")).unwrap();
        assert_eq!(first, Some(0));
        assert_eq!(find_line_backwards(&p, end, 1000, &|l| l.starts_with("표시")).unwrap(), None, "상한까지만 본다");
        let _ = std::fs::remove_file(&p);
    }
}
