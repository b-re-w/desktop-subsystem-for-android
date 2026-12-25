//! Reading the program lists a computer follows and picking the one that counts.

use ed25519_dalek::VerifyingKey;

use super::download::Fetch;
use super::program::{self, ProgramError, ProgramManifest, ReleaseChannel};

/// Where a subsystem's program lists are, and who may sign them.
#[derive(Debug, Clone, Copy)]
pub struct ProgramLists<'a> {
    /// The subsystem's short name, for messages.
    pub product: &'a str,
    /// The list of the stable channel. Its signature is at the same URL plus `.sig`.
    pub stable: Option<&'a str>,
    /// The list of the pre-release channel, read beside the stable one on that channel.
    pub prerelease: Option<&'a str>,
    /// Public keys, any of which may sign the lists.
    pub keys: &'a [VerifyingKey],
}

/// Why a list was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListProblem {
    /// The list could not be fetched.
    List(String),
    /// Its signature could not be fetched.
    Signature(String),
    /// It is not signed by a trusted key, or not one this build can read.
    Refused(ProgramError),
}

impl From<ListProblem> for ProgramError {
    fn from(problem: ListProblem) -> ProgramError {
        match problem {
            ListProblem::List(why) => ProgramError::Download(format!("the program list: {why}")),
            ListProblem::Signature(why) => {
                ProgramError::BadSignature(format!("fetching the signature: {why}"))
            }
            ListProblem::Refused(error) => error,
        }
    }
}

impl<'a> ProgramLists<'a> {
    /// The lists `channel` reads, with the channel each is published on: on the pre-release
    /// channel the pre-release list, then the stable list on either channel.
    pub fn on(
        &self,
        channel: ReleaseChannel,
    ) -> Result<Vec<(ReleaseChannel, &'a str)>, ProgramError> {
        let prerelease = self.prerelease.filter(|_| channel.takes_prereleases());
        let lists: Vec<_> = prerelease
            .map(|url| (ReleaseChannel::Prerelease, url))
            .into_iter()
            .chain(self.stable.map(|url| (ReleaseChannel::Stable, url)))
            .collect();
        if lists.is_empty() {
            return Err(ProgramError::Off(format!(
                "the configuration names no program list for the {channel} channel"
            )));
        }
        Ok(lists)
    }

    /// Reads the lists of `channel` and picks the one to follow, with the channel it was
    /// published on. `unread` is told of each list that could not be read (its channel, its
    /// URL and why), and the other one is followed; only when no list can be read is it an
    /// error.
    pub fn newest(
        &self,
        channel: ReleaseChannel,
        fetch: &dyn Fetch,
        unread: &mut dyn FnMut(ReleaseChannel, &str, &ListProblem),
    ) -> Result<(ReleaseChannel, ProgramManifest), ProgramError> {
        let (mut stable, mut prerelease, mut first_problem) = (None, None, None);
        for (list, url) in self.on(channel)? {
            match self.read(url, fetch) {
                Ok(read) if list == ReleaseChannel::Stable => stable = Some(read),
                Ok(read) => prerelease = Some(read),
                Err(problem) => {
                    unread(list, url, &problem);
                    first_problem.get_or_insert(problem);
                }
            }
        }
        match program::choose(channel, stable.as_ref(), prerelease.as_ref()) {
            Some((list, chosen)) => Ok((list, chosen.clone())),
            None => Err(first_problem.map_or_else(
                || {
                    ProgramError::Off(format!(
                        "there is no program list for the {channel} channel"
                    ))
                },
                ProgramError::from,
            )),
        }
    }

    /// Fetches the list at `url` and its signature, and checks both.
    fn read(&self, url: &str, fetch: &dyn Fetch) -> Result<ProgramManifest, ListProblem> {
        let mut list = Vec::new();
        fetch.fetch(url, &mut list).map_err(ListProblem::List)?;
        let mut signature = Vec::new();
        fetch
            .fetch(&format!("{url}.sig"), &mut signature)
            .map_err(ListProblem::Signature)?;
        let signature = String::from_utf8_lossy(&signature);
        program::verify(self.product, &list, &signature, self.keys).map_err(ListProblem::Refused)
    }
}
