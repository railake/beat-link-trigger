//! Stands in for the recording session in builds without the `recording` feature:
//! starting a recording explains that it is not built in.

use super::tracklist::{DeckObservation, Entry};
use super::{InputDevice, Levels, RecorderConfig, RecordingResult};
use std::convert::Infallible;
use std::path::{Path, PathBuf};

const NOT_BUILT: &str =
    "This copy of Beat Link Trigger was built without set recording (the `recording` feature).";

pub(super) fn input_devices() -> Result<Vec<InputDevice>, String> {
    Err(NOT_BUILT.into())
}

pub(super) struct Session(Infallible);

impl Session {
    pub(super) fn start(_: &RecorderConfig) -> Result<Session, String> {
        Err(NOT_BUILT.into())
    }
    pub(super) fn observe(&mut self, _: &DeckObservation) {
        match self.0 {}
    }
    pub(super) fn deck_lost(&mut self, _: u8) {
        match self.0 {}
    }
    pub(super) fn failed(&self) -> bool {
        match self.0 {}
    }
    pub(super) fn levels(&self) -> Levels {
        match self.0 {}
    }
    pub(super) fn elapsed_secs(&self) -> f64 {
        match self.0 {}
    }
    pub(super) fn lost_secs(&self) -> f64 {
        match self.0 {}
    }
    pub(super) fn skipped_secs(&self) -> f64 {
        match self.0 {}
    }
    pub(super) fn bytes_written(&self) -> u64 {
        match self.0 {}
    }
    pub(super) fn audio_files(&self) -> Vec<PathBuf> {
        match self.0 {}
    }
    pub(super) fn tracklist_path(&self) -> &Path {
        match self.0 {}
    }
    pub(super) fn format(&self) -> &str {
        match self.0 {}
    }
    pub(super) fn input(&self) -> &str {
        match self.0 {}
    }
    pub(super) fn entries(&self) -> Vec<Entry> {
        match self.0 {}
    }
    pub(super) fn finish(self) -> RecordingResult {
        match self.0 {}
    }
}

pub(super) struct Monitor(Infallible);

impl Monitor {
    pub(super) fn open(_: &RecorderConfig) -> Result<Monitor, String> {
        Err(NOT_BUILT.into())
    }
    pub(super) fn levels(&self) -> Levels {
        match self.0 {}
    }
    pub(super) fn input_label(&self) -> String {
        match self.0 {}
    }
    pub(super) fn error(&self) -> Option<String> {
        match self.0 {}
    }
}
