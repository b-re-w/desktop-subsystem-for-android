//! Parts of what an address holds, all of them over one connection.
//!
//! A server far away takes as long to answer as a message takes to it and back, whatever is asked for.
//! So many parts are asked for in one question, whose answer has them one after the other, and one curl
//! has several such questions over the connection it has. Each part is given on as it comes. A server that
//! does not answer so is asked for each part by itself. When the connection ends in between, the rest is asked for
//! again, from the first part that did not come whole. When nobody can be reached at all the error is
//! [`io::ErrorKind::NetworkUnreachable`], and not that a server refused.

use std::io::{self, BufRead, Read};
use std::ops::Range;

use dsx_files::bytes::{length_of, Bytes, Taker};

use super::{part_of, Answer, Head, Refusal, Web, What};

/// The most stretches in one question. A server that takes several takes at least so many: Apache's limit is
/// 200, and the head of a question may be some 8 KB.
const TOGETHER: usize = 128;
/// The most questions one curl is told of.
const QUESTIONS: usize = 64;
/// The longest line before a part of an answer.
const LONGEST_LINE: u64 = 4096;

/// What an address holds, read in parts. Whoever reads it checks the content.
pub struct Remote {
    web: Web,
    url: String,
    size: u64,
}

impl Remote {
    /// What `url` holds, which is `size` bytes long.
    pub fn new(web: Web, url: impl Into<String>, size: u64) -> Remote {
        Remote {
            web,
            url: url.into(),
            size,
        }
    }

    /// Asks for `parts`, `together` stretches in one question, and gives `got` each as it came, with its
    /// number. How many came is counted in `came`.
    fn ask(
        &self,
        parts: &[Range<u64>],
        together: usize,
        came: &mut usize,
        got: &mut dyn FnMut(usize, Vec<u8>) -> io::Result<()>,
    ) -> Result<(), Stopped> {
        let runs = runs(parts);
        let groups: Vec<_> = runs.chunks(together).collect();
        let what = What::Parts(&groups);
        let mut answer = (self
            .web
            .ask(&self.url, &self.web.agent, &self.web.policy, &what))
        .map_err(|refusal| match refusal.is_away() {
            true => Stopped::Cut(refusal.why, true),
            false => Stopped::Refused(refusal.why),
        })?;
        for (index, group) in groups.iter().enumerate() {
            if index > 0 {
                answer.head = next_head(&mut answer)?;
            }
            let between = match group.len() {
                1 => None,
                _ => Some(answer.head.boundary.take().ok_or_else(|| {
                    let why = "the server does not give several parts in one answer";
                    Stopped::Refused(format!("{}: {why}", self.url))
                })?),
            };
            for run in *group {
                let part = match &between {
                    Some(between) => next_part(&mut answer, between)?,
                    None => answer.head.part,
                };
                if part != Some((run.start, run.end)) {
                    return Err(Stopped::Refused(format!(
                        "{}: the server gave another part than bytes {} to {}",
                        self.url, run.start, run.end
                    )));
                }
                let mut at = run.start;
                while at < run.end {
                    let part = &parts[*came];
                    let mut bytes = vec![0; length_of(part).map_err(Stopped::Own)?];
                    if let Err(why) = answer.body.read_exact(&mut bytes) {
                        return Err(cut_off(&mut answer, &why));
                    }
                    got(*came, bytes).map_err(Stopped::Own)?;
                    at = part.end;
                    *came += 1;
                }
            }
            if let Some(between) = &between {
                let end = format!("--{between}--");
                if !line(&mut answer)?.is_empty() || line(&mut answer)? != end {
                    return Err(no_part(&answer));
                }
            }
        }
        Ok(())
    }
}

/// Why not all parts came.
enum Stopped {
    /// The connection ended, and whether as one does that is not there any more.
    Cut(String, bool),
    /// The server does not give them.
    Refused(String),
    /// Who takes them wants no more.
    Own(io::Error),
}

fn cut_off(answer: &mut Answer, why: &io::Error) -> Stopped {
    match answer.end() {
        Err(refusal) => {
            let is_away = refusal.is_away();
            Stopped::Cut(refusal.why, is_away)
        }
        Ok(()) => Stopped::Cut(format!("{}: {why}", answer.url), false),
    }
}

/// Reads what stands before a part of an answer that has several, and says which it is.
fn next_part(answer: &mut Answer, between: &str) -> Result<Option<(u64, u64)>, Stopped> {
    if !line(answer)?.is_empty() || line(answer)?.strip_prefix("--") != Some(between) {
        return Err(no_part(answer));
    }
    let mut part = None;
    loop {
        let field = line(answer)?;
        match field.split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("content-range") => {
                part = part_of(value.trim());
            }
            None if field.is_empty() => return Ok(part),
            _ => {}
        }
    }
}

fn no_part(answer: &Answer) -> Stopped {
    let why = "the server's answer has no part where one should begin or end";
    Stopped::Refused(format!("{}: {why}", answer.url))
}

/// The next line of an answer, without its end.
fn line(answer: &mut Answer) -> Result<String, Stopped> {
    let mut line = Vec::new();
    let read = (&mut answer.body)
        .take(LONGEST_LINE)
        .read_until(b'\n', &mut line);
    match read {
        Ok(_) if line.ends_with(b"\n") => Ok(String::from_utf8_lossy(&line).trim_end().to_owned()),
        Ok(read) if read as u64 == LONGEST_LINE => Err(no_part(answer)),
        Ok(_) => Err(cut_off(answer, &io::ErrorKind::UnexpectedEof.into())),
        Err(why) => Err(cut_off(answer, &why)),
    }
}

fn next_head(answer: &mut Answer) -> Result<Head, Stopped> {
    match Head::read(&mut answer.body) {
        Ok(Some(head)) if head.status == 206 => Ok(head),
        // What a server that is busy says may be another thing the next time.
        Ok(Some(head)) if Refusal::passes(head.status) => {
            let why = format!("{}: the server answered HTTP {}", answer.url, head.status);
            Err(Stopped::Cut(why, false))
        }
        Ok(Some(head)) => Err(Stopped::Refused(format!(
            "{}: the server answered HTTP {} to one of several parts",
            answer.url, head.status
        ))),
        Ok(None) => Err(cut_off(answer, &io::ErrorKind::UnexpectedEof.into())),
        Err(why) => Err(Stopped::Cut(format!("{}: {why}", answer.url), false)),
    }
}

/// The stretches to ask for: parts that follow each other are one.
fn runs(parts: &[Range<u64>]) -> Vec<Range<u64>> {
    let mut runs: Vec<Range<u64>> = Vec::new();
    for part in parts {
        match runs.last_mut() {
            Some(last) if last.end == part.start => last.end = part.end,
            _ => runs.push(part.clone()),
        }
    }
    runs
}

/// How many of the first of `parts` are `most` stretches.
fn at_once(parts: &[Range<u64>], most: usize) -> usize {
    let mut runs = 0;
    let mut end = None;
    for (index, part) in parts.iter().enumerate() {
        if end != Some(part.start) {
            runs += 1;
            if runs > most {
                return index;
            }
        }
        end = Some(part.end);
    }
    parts.len()
}

impl Bytes for Remote {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        if into.is_empty() {
            return Ok(());
        }
        let end = at.checked_add(into.len() as u64);
        let part = at..end.ok_or(io::ErrorKind::UnexpectedEof)?;
        self.read_each(&[part], &mut |_, bytes| {
            into.copy_from_slice(&bytes);
            Ok(())
        })
    }

    fn read_each(&self, wanted: &[Range<u64>], got: Taker<'_>) -> io::Result<()> {
        if wanted.iter().any(|part| part.end > self.size) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if wanted.iter().any(Range::is_empty) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut done = 0;
        let mut together = TOGETHER;
        let mut left = self.web.policy.again;
        while done < wanted.len() {
            let rest = &wanted[done..];
            let rest = &rest[..at_once(rest, together * QUESTIONS)];
            let mut came = 0;
            let asked = self.ask(rest, together, &mut came, &mut |index, bytes| {
                got(done + index, bytes)
            });
            done += came;
            match asked {
                Ok(()) => {}
                Err(Stopped::Own(why)) => return Err(why),
                Err(Stopped::Refused(_)) if together > 1 && runs(rest).len() > 1 => together = 1,
                Err(Stopped::Refused(why)) => return Err(io::Error::other(why)),
                // One that came nowhere is not asked for ever.
                Err(Stopped::Cut(why, _)) if came > 0 && left > 0 => {
                    left -= 1;
                    eprintln!("{why}; going on after {done} of {} parts", wanted.len());
                }
                Err(Stopped::Cut(why, true)) => {
                    return Err(io::Error::new(io::ErrorKind::NetworkUnreachable, why))
                }
                Err(Stopped::Cut(why, false)) => return Err(io::Error::other(why)),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr36_parts_that_follow_each_other_are_asked_for_as_one() {
        let parts = [0..4, 4..8, 20..24, 8..12, 12..13];
        assert_eq!(runs(&parts), [0..8, 20..24, 8..13]);
        assert_eq!(at_once(&parts, 3), parts.len());
        let far: Vec<_> = (0..29).map(|at| at * 10..at * 10 + 5).collect();
        assert_eq!(at_once(&far, 20), 20);
    }
}
