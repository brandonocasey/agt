//! A private cache of the API responses in each Claude Code transcript, so a command that prices
//! a session parses only the bytes appended since its last run. An entry holds what was parsed up
//! to the last complete line, and is rebuilt whole when the file shrank, was replaced, or no
//! longer matches the bytes the entry ends at.

use std::collections::HashSet;
use std::fs::{self, File, Metadata};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1_smol::Sha1;

use super::locate::Transcript;
use super::records::{Call, Responses};
use crate::core::error::{Result, ctx};
use crate::core::harness::Harness;
use crate::core::local;

const VERSION: u32 = 1;
/// The directory of entries under the agents cache; `agt cleanup` sweeps it.
pub const DIR: &str = "transcript-calls";
/// Bytes before an entry's offset that must still match for the file to count as appended to.
const TAIL_BYTES: u64 = 256;

/// What identifies one state of a file.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}

impl Identity {
    fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        }
    }
}

#[derive(Deserialize)]
struct Stored {
    version: u32,
    path: String,
    file: Identity,
    /// Bytes of complete lines parsed.
    offset: u64,
    /// SHA-1 of the bytes just before `offset`.
    tail: String,
    anonymous: usize,
    calls: Vec<(String, String, Value)>,
}

#[derive(Serialize)]
struct Saved<'a> {
    version: u32,
    path: &'a str,
    file: Identity,
    offset: u64,
    tail: &'a str,
    anonymous: usize,
    calls: Vec<(&'a str, &'a str, &'a Value)>,
}

/// The SHA-1 of the up to [`TAIL_BYTES`] bytes of `file` that end at `end`.
fn tail_hash(file: &mut File, end: u64) -> std::io::Result<String> {
    let start = end.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (end - start) as usize];
    file.read_exact(&mut bytes)?;
    Ok(Sha1::from(&bytes).digest().to_string())
}

impl Transcript {
    /// The API responses of this transcript for pricing, as `api_calls("", seen)` returns them
    /// except that tool counts are zero. A Claude Code transcript is read through the cache
    /// under the agents cache directory; when the cache cannot be used a warning says so and the
    /// whole file is read.
    pub fn cost_calls(&self, seen: &mut HashSet<String>) -> Vec<Call> {
        if self.harness != Harness::Claude {
            return self.api_calls("", seen);
        }
        let cached = local::agents_cache()
            .and_then(|cache| self.cached_responses(&cache.join(DIR)).map(|read| read.0));
        match cached {
            Ok(responses) => responses.into_calls(seen),
            Err(error) => {
                eprintln!("warning: transcript cache not used: {error}");
                self.api_calls("", seen)
            }
        }
    }

    /// The responses of this transcript and how many of its bytes were parsed to get them.
    fn cached_responses(&self, dir: &Path) -> Result<(Responses, u64)> {
        let Ok(mut file) = File::open(&self.path) else {
            return Ok((Responses::default(), 0));
        };
        let now = Identity::of(&file.metadata().map_err(ctx("stat transcript"))?);
        let entry = entry_path(dir, &self.path);
        let stored = load(&entry, &self.path);
        let reusable = stored.filter(|stored| self.continues(stored, now, &mut file));
        let (mut responses, start) = match &reusable {
            Some(stored) => (
                Responses::restored(stored.anonymous, stored.calls.iter().cloned()),
                stored.offset,
            ),
            None => (Responses::default(), 0),
        };
        file.seek(SeekFrom::Start(start))
            .map_err(ctx("seek transcript"))?;
        let mut reader = BufReader::new(file);
        let tail = read_lines(&mut reader, &mut responses, start);
        let unchanged = reusable
            .as_ref()
            .is_some_and(|stored| stored.offset == tail.complete_end && stored.file == now);
        if !unchanged {
            let file = Identity {
                size: start + tail.read,
                ..now
            };
            let parsed = Parsed {
                responses: &responses,
                file,
                offset: tail.complete_end,
            };
            self.save(&entry, &parsed, reader.get_mut());
        }
        // An unterminated last line counts for this run but is not kept: its writer may not be done.
        take_line(&mut responses, &tail.fragment);
        Ok((responses, tail.read))
    }

    /// Whether `stored` is this transcript's own parse of a prefix of `file`, which is `now`.
    fn continues(&self, stored: &Stored, now: Identity, file: &mut File) -> bool {
        let is_same_file = Path::new(&stored.path) == self.path
            && stored.file.dev == now.dev
            && stored.file.ino == now.ino;
        let prefix_is_intact = stored.file == now
            || tail_hash(file, stored.offset).is_ok_and(|hash| hash == stored.tail);
        stored.version == VERSION && is_same_file && stored.offset <= now.size && prefix_is_intact
    }

    /// Writes the entry for `responses` as parsed through `offset`. A failure warns: the next run
    /// parses more, and the result stays right.
    fn save(&self, entry: &Path, parsed: &Parsed, from: &mut File) {
        let Parsed {
            responses,
            file,
            offset,
        } = *parsed;
        let (anonymous, calls) = responses.parts();
        let result = tail_hash(from, offset)
            .map_err(ctx("read transcript tail"))
            .and_then(|tail| {
                let saved = Saved {
                    version: VERSION,
                    path: &self.path.to_string_lossy(),
                    file,
                    offset,
                    tail: &tail,
                    anonymous,
                    calls: calls.collect(),
                };
                let data = serde_json::to_vec(&saved).map_err(ctx("encode transcript cache"))?;
                let dir = entry.parent().unwrap_or(Path::new("."));
                local::private_dir(dir)?;
                local::write_atomic(entry, &data, false, || Ok(()))
            });
        if let Err(error) = result {
            eprintln!("warning: transcript cache not saved: {error}");
        }
    }
}

/// What [`read_lines`] saw: the bytes through the last complete line, all the bytes read, and the
/// unterminated line after them, if any.
struct Tail {
    complete_end: u64,
    read: u64,
    fragment: Vec<u8>,
}

/// Feeds each complete line of `reader`, which sits at `start`, to `responses`. A read error ends
/// the parse there, as the end of the file does.
fn read_lines(reader: &mut impl BufRead, responses: &mut Responses, start: u64) -> Tail {
    let mut tail = Tail {
        complete_end: start,
        read: 0,
        fragment: Vec::new(),
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        let Ok(count) = reader.read_until(b'\n', &mut line) else {
            break;
        };
        if count == 0 {
            break;
        }
        tail.read += count as u64;
        if line.ends_with(b"\n") {
            tail.complete_end += count as u64;
            take_line(responses, &line);
        } else {
            tail.fragment = line;
            break;
        }
    }
    tail
}

/// A transcript's responses as parsed through `offset`, which is `file`'s state when parsed.
#[derive(Clone, Copy)]
struct Parsed<'a> {
    responses: &'a Responses,
    file: Identity,
    offset: u64,
}

fn take_line(responses: &mut Responses, line: &[u8]) {
    if let Ok(record) = serde_json::from_str::<Value>(&String::from_utf8_lossy(line)) {
        responses.take(&record);
    }
}

fn entry_path(dir: &Path, transcript: &Path) -> PathBuf {
    let name = Sha1::from(transcript.as_os_str().as_encoded_bytes())
        .digest()
        .to_string();
    dir.join(format!("{name}.json"))
}

/// The entry at `path` when it is a readable regular file of this version for `transcript`.
fn load(path: &Path, transcript: &Path) -> Option<Stored> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let stored: Stored = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (stored.version == VERSION && Path::new(&stored.path) == transcript).then_some(stored)
}

#[cfg(test)]
mod tests;
