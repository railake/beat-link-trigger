//! Approval for expressions that came from somewhere else.
//!
//! Trigger and show files carry Rhai expressions, and those run on this computer
//! with access to the network (UDP, TCP and OSC to any address), MIDI and the
//! players. Opening a file someone else made must not run its code until the user
//! has looked at it and agreed. So the expression engine only compiles source the
//! user has approved: expressions they typed and applied themselves, ones they
//! turned on after reviewing them, and everything they already had when this check
//! first ran.
//!
//! Approval is kept as SHA-256 digests of the exact source text, in a file next to
//! the preferences and never inside a trigger or show file, so a file cannot vouch
//! for itself. Changing an expression outside Beat Link Trigger needs approval again.

use crate::config::Settings;
use crate::shows::Show;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The owner of expressions in the trigger settings (see [`PendingExpression`]).
pub const TRIGGERS_OWNER: &str = "Triggers";

/// Where approvals are kept.
pub fn default_trust_path() -> PathBuf {
    crate::config::default_preferences_path().with_file_name("trusted-expressions.json")
}

#[derive(Serialize, Deserialize, Default)]
struct TrustFile {
    version: u32,
    /// Hex SHA-256 digests of approved expression source.
    trusted: BTreeSet<String>,
}

/// The expressions this user has approved.
pub struct ExpressionTrust {
    /// Where approvals are saved; `None` keeps them in memory only.
    path: Option<PathBuf>,
    trusted: RwLock<BTreeSet<String>>,
    first_use: bool,
}

impl std::fmt::Debug for ExpressionTrust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExpressionTrust")
            .field("path", &self.path)
            .field("approved", &self.trusted.read().len())
            .finish()
    }
}

impl ExpressionTrust {
    /// Load approvals from `path`. A missing file means this check has never run
    /// (see [`ExpressionTrust::is_first_use`]). A file that cannot be read approves
    /// nothing, rather than everything.
    pub fn load(path: &Path) -> ExpressionTrust {
        let (trusted, first_use) = match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<TrustFile>(&text) {
                Ok(file) => (file.trusted, false),
                Err(e) => {
                    log::error!(
                        "Unable to read approved expressions from {}: {e}. Expressions from files will need approving again.",
                        path.display()
                    );
                    (BTreeSet::new(), false)
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (BTreeSet::new(), true),
            Err(e) => {
                log::error!(
                    "Unable to read approved expressions from {}: {e}",
                    path.display()
                );
                (BTreeSet::new(), false)
            }
        };
        ExpressionTrust {
            path: Some(path.to_path_buf()),
            trusted: RwLock::new(trusted),
            first_use,
        }
    }

    /// Approvals that are never saved (for tests).
    pub fn in_memory() -> ExpressionTrust {
        ExpressionTrust {
            path: None,
            trusted: RwLock::new(BTreeSet::new()),
            first_use: false,
        }
    }

    /// Whether there was no approvals file yet: the first run with this check, when
    /// the user's existing preferences and shows should be approved as they are.
    pub fn is_first_use(&self) -> bool {
        self.first_use
    }

    /// Whether `source` may be compiled and run. Empty source is harmless.
    pub fn is_trusted(&self, source: &str) -> bool {
        source.trim().is_empty() || self.trusted.read().contains(&digest(source))
    }

    /// Approve sources and save, if any were new.
    pub fn approve<'a>(&self, sources: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
        let added = {
            let mut trusted = self.trusted.write();
            let mut added = false;
            for source in sources {
                if !source.trim().is_empty() {
                    added |= trusted.insert(digest(source));
                }
            }
            added
        };
        if added {
            self.save()
        } else {
            Ok(())
        }
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let file = TrustFile {
            version: 1,
            trusted: self.trusted.read().clone(),
        };
        let text = serde_json::to_string_pretty(&file).map_err(io::Error::other)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.partial");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)
    }
}

fn digest(source: &str) -> String {
    Sha256::digest(source.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An expression that will not run until it is approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingExpression {
    /// Where it lives: "Triggers", or a show's name.
    pub owner: String,
    /// Which expression it is.
    pub description: String,
    pub source: String,
}

/// Every expression in the trigger settings that runs, with a description.
pub fn settings_expressions(settings: &Settings) -> Vec<PendingExpression> {
    let global = settings.expressions.iter().map(|(kind, source)| PendingExpression {
        owner: TRIGGERS_OWNER.into(),
        description: format!("Global {} expression", kind_title(kind)),
        source: source.clone(),
    });
    let triggers = settings.triggers.iter().enumerate().flat_map(|(i, t)| {
        let name = if t.comment.trim().is_empty() {
            format!("Trigger {}", i + 1)
        } else {
            format!("Trigger \"{}\"", t.comment.trim())
        };
        t.expressions
            .iter()
            .map(move |(kind, source)| PendingExpression {
                owner: TRIGGERS_OWNER.into(),
                description: format!("{name} {} expression", kind_title(kind)),
                source: source.clone(),
            })
    });
    global
        .chain(triggers)
        .filter(|e| !e.source.trim().is_empty())
        .collect()
}

/// Every expression in a show that runs: those of its tracks and their cues.
pub fn show_expressions(show: &Show, title: &str) -> Vec<PendingExpression> {
    let mut out = Vec::new();
    for track in show.tracks.values() {
        let track_name = if track.metadata.title.trim().is_empty() {
            "Track".to_string()
        } else {
            format!("\"{}\"", track.metadata.title.trim())
        };
        for (kind, source) in &track.expressions {
            out.push(PendingExpression {
                owner: title.into(),
                description: format!("{track_name} {} expression", kind_title(kind)),
                source: source.clone(),
            });
        }
        for cue in &track.cues {
            for (kind, source) in &cue.expressions {
                out.push(PendingExpression {
                    owner: title.into(),
                    description: format!(
                        "{track_name} cue \"{}\" {} expression",
                        cue.comment.trim(),
                        kind_title(kind)
                    ),
                    source: source.clone(),
                });
            }
        }
    }
    out.retain(|e| !e.source.trim().is_empty());
    out
}

/// The expressions in `settings` and the open `shows` (title, show) that are
/// turned off because they have not been approved.
pub fn unapproved<'a>(
    trust: &ExpressionTrust,
    settings: &Settings,
    shows: impl IntoIterator<Item = (String, &'a Show)>,
) -> Vec<PendingExpression> {
    let mut all = settings_expressions(settings);
    for (title, show) in shows {
        all.extend(show_expressions(show, &title));
    }
    all.retain(|e| !trust.is_trusted(&e.source));
    all
}

/// "started-on-beat" → "Started On Beat".
fn kind_title(kind: &str) -> String {
    kind.split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_approved_source_is_trusted() {
        let trust = ExpressionTrust::in_memory();
        assert!(trust.is_trusted(""));
        assert!(trust.is_trusted("   \n"));
        assert!(!trust.is_trusted("udp_send(\"10.0.0.1\", 9, \"x\")"));
        trust.approve(["udp_send(\"10.0.0.1\", 9, \"x\")"]).unwrap();
        assert!(trust.is_trusted("udp_send(\"10.0.0.1\", 9, \"x\")"));
        // Any change needs approving again.
        assert!(!trust.is_trusted("udp_send(\"10.0.0.2\", 9, \"x\")"));
    }

    #[test]
    fn approvals_are_saved_and_a_missing_file_is_first_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trusted-expressions.json");
        let trust = ExpressionTrust::load(&path);
        assert!(trust.is_first_use());
        trust.approve(["log_info(\"hi\")"]).unwrap();
        let again = ExpressionTrust::load(&path);
        assert!(!again.is_first_use());
        assert!(again.is_trusted("log_info(\"hi\")"));
        assert!(!again.is_trusted("log_info(\"bye\")"));
    }

    #[test]
    fn an_unreadable_file_approves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trusted-expressions.json");
        fs::write(&path, "not json").unwrap();
        let trust = ExpressionTrust::load(&path);
        assert!(!trust.is_first_use());
        assert!(!trust.is_trusted("log_info(\"hi\")"));
    }

    #[test]
    fn lists_the_expressions_that_run() {
        let mut settings = Settings::default();
        settings
            .expressions
            .insert("setup".into(), "log_info(\"global\")".into());
        let mut trigger = crate::config::TriggerConfig {
            comment: "Lights".into(),
            ..Default::default()
        };
        trigger
            .expressions
            .insert("activation".into(), "osc_send(\"x\")".into());
        trigger.expressions.insert("beat".into(), "  ".into());
        settings.triggers.push(trigger);
        let found = settings_expressions(&settings);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].description, "Global Setup expression");
        assert_eq!(found[1].description, "Trigger \"Lights\" Activation expression");
    }
}
