use super::*;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};

const MAX_LINE: usize = 256 * 1024;
const STRIDE: u64 = 32;
fn bad() -> ApiError {
    error("transcript_error")
}
pub(super) fn open(
    ctx: &SessionContext,
    s: &str,
    projects: &ProjectService,
    write: bool,
) -> Result<Option<File>> {
    if s.is_empty()
        || s.len() > 128
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(bad());
    }
    let path = Path::new(&ctx.root)
        .join(".ai")
        .join("sessions")
        .join(format!("{s}.jsonl"));
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && ctx.resume.is_none() => {
            if !write {
                return Ok(None);
            }
            projects.ensure_transcript(&ctx.root, s)?;
        }
        _ => return Err(bad()),
    }
    Ok(Some(checked_file(&path, write, false)?))
}

fn checked_file(path: &Path, append: bool, repair: bool) -> Result<File> {
    if fs::canonicalize(path).map_err(|_| bad())? != path {
        return Err(bad());
    }
    let mut opts = OpenOptions::new();
    opts.read(true).append(append).write(repair);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| bad())?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::*;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns this live handle and info is valid writable storage.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(bad());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata().map_err(|_| bad())?.nlink() != 1 {
            return Err(bad());
        }
    }
    Ok(file)
}

#[derive(Default)]
pub(super) struct Journal {
    offsets: Vec<u64>,
    count: u64,
    size: u64,
    modified: Option<std::time::SystemTime>,
    turns: HashMap<Uuid, (u64, String)>,
    pub last: Option<Uuid>,
    pub failure: Option<String>,
    pub started: bool,
}
impl Journal {
    pub fn seq(&self) -> u64 {
        self.count
    }
    pub fn state(&self, id: Uuid) -> Option<&str> {
        self.turns.get(&id).map(|t| t.1.as_str())
    }
    fn index(&mut self, e: &AiEvent, len: u64) -> Result<()> {
        if e.seq != self.seq() + 1 || e.v != 1 {
            return Err(bad());
        }
        let id = e.turn_id;
        if e.kind == "turn.accepted" {
            if self.unfinished() || self.turns.contains_key(&id) || e.text.is_none() {
                return Err(bad());
            }
            self.turns.insert(id, (self.size, "starting".into()));
            self.last = Some(id);
            self.failure = None;
        } else {
            if self.last != Some(id) || !self.unfinished() {
                return Err(bad());
            }
            let state = &mut self.turns.get_mut(&id).ok_or_else(bad)?.1;
            match e.kind.as_str() {
                "turn.started" => {
                    *state = "running".into();
                    self.started = true;
                }
                "assistant.delta" | "tool.started" | "tool.finished" => {}
                _ if e.terminal() => {
                    *state = e.kind[5..].into();
                    self.failure = e.error_code.clone();
                }
                _ => return Err(bad()),
            }
        }
        if self.count.is_multiple_of(STRIDE) {
            self.offsets.push(self.size);
        }
        self.count += 1;
        self.size += len;
        Ok(())
    }
    pub fn unfinished(&self) -> bool {
        matches!(
            self.last.and_then(|id| self.state(id)),
            Some("starting" | "running")
        )
    }

    // Cache offsets, never the message bodies. Rescan only on first use or an external change.
    pub fn load(&mut self, file: &mut File, root: &str, s: &str, active: bool) -> Result<()> {
        let meta = file.metadata().map_err(|_| bad())?;
        let modified = meta.modified().ok();
        if meta.len() == self.size && self.modified == modified {
            return Ok(());
        }
        if active {
            return Err(bad());
        }
        let mut idx = Self::default();
        let mut reader = BufReader::new(&mut *file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader
                .by_ref()
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut line)
                .map_err(|_| bad())?;
            if n == 0 {
                break;
            }
            if n > MAX_LINE {
                return Err(bad());
            }
            if !line.ends_with(b"\n") {
                // A complete record can survive a crash just before its newline.
                if let Ok(event) = serde_json::from_slice::<AiEvent>(&line) {
                    idx.index(&event, n as u64 + 1)?;
                    let mut writable = open_for_repair(root, s)?;
                    writable.seek(SeekFrom::End(0)).map_err(|_| bad())?;
                    writable
                        .write_all(b"\n")
                        .and_then(|_| writable.sync_data())
                        .map_err(|_| bad())?;
                    break;
                }
                let dir = Path::new(root).join(".ai/sessions");
                let mut backup = aidesk_device::private_temp_file(&dir).map_err(|_| bad())?;
                backup
                    .write_all(&line)
                    .and_then(|_| backup.as_file().sync_all())
                    .map_err(|_| bad())?;
                backup
                    .persist_noclobber(dir.join(format!("{s}.{}.partial", Uuid::new_v4())))
                    .map_err(|_| bad())?;
                let writable = open_for_repair(root, s)?;
                writable.set_len(idx.size).map_err(|_| bad())?;
                break;
            }
            let event: AiEvent = serde_json::from_slice(&line).map_err(|_| bad())?;
            idx.index(&event, n as u64)?;
        }
        idx.modified = modified;
        *self = idx;
        Ok(())
    }
    pub fn append(&mut self, file: &mut File, e: AiEvent) -> Result<()> {
        let mut bytes = serde_json::to_vec(&e).map_err(|_| bad())?;
        bytes.push(b'\n');
        if bytes.len() > MAX_LINE || file.metadata().map_err(|_| bad())?.len() != self.size {
            return Err(bad());
        }
        file.write_all(&bytes).map_err(|_| bad())?;
        if e.terminal() || e.kind == "turn.accepted" {
            file.sync_data().map_err(|_| bad())?;
        }
        self.index(&e, bytes.len() as u64)?;
        self.modified = file.metadata().ok().and_then(|m| m.modified().ok());
        Ok(())
    }
    pub fn accepted(&self, file: &mut File, id: Uuid) -> Result<Option<AiEvent>> {
        let Some((offset, _)) = self.turns.get(&id) else {
            return Ok(None);
        };
        file.seek(SeekFrom::Start(*offset)).map_err(|_| bad())?;
        Ok(Some(read_event(&mut BufReader::new(file))?.0))
    }
    pub fn page(&self, file: &mut File, after: u64, limit: usize) -> Result<EventPage> {
        let mut events = Vec::new();
        let mut bytes = 0;
        if after < self.seq() {
            file.seek(SeekFrom::Start(self.offsets[(after / STRIDE) as usize]))
                .map_err(|_| bad())?;
            let mut reader = BufReader::new(file);
            for _ in 0..after % STRIDE {
                read_event(&mut reader)?;
            }
            while events.len() < limit && after + (events.len() as u64) < self.seq() {
                let (event, n) = read_event(&mut reader)?;
                if bytes + n > 2 * 1024 * 1024 {
                    break;
                }
                bytes += n;
                events.push(event);
            }
        }
        let next_seq = after + events.len() as u64;
        Ok(EventPage {
            events,
            next_seq,
            has_more: next_seq < self.seq(),
        })
    }
}
fn read_event(reader: &mut impl BufRead) -> Result<(AiEvent, usize)> {
    let mut line = Vec::new();
    let n = reader
        .take(MAX_LINE as u64)
        .read_until(b'\n', &mut line)
        .map_err(|_| bad())?;
    if !line.ends_with(b"\n") {
        return Err(bad());
    }
    Ok((serde_json::from_slice(&line).map_err(|_| bad())?, n))
}
fn open_for_repair(root: &str, s: &str) -> Result<File> {
    let path = Path::new(root)
        .join(".ai/sessions")
        .join(format!("{s}.jsonl"));
    checked_file(&path, false, true)
}
