# Beat Link Trigger — Rust rewrite

This branch contains a ground-up rewrite of Beat Link Trigger (BLT) in Rust,
alongside the original Clojure sources (which remain the reference until the
rewrite reaches full parity). It replaces both BLT itself and the Java
[beat-link](https://github.com/Deep-Symmetry/beat-link) library it depends on, so
no JVM is needed.

```
Cargo.toml                       workspace
crates/beat-link/                Pro DJ Link protocol (port of the Java beat-link library)
crates/beat-link-trigger/        the application: triggers, expressions, shows, GUI, CLI
```

## Building and running

Requires Rust 1.80 or newer. On Linux the MIDI and GUI features need the ALSA
development headers at build time (`libasound2-dev`) and an X11 or Wayland
desktop at run time.

```bash
cargo build --release
```

```bash
./target/release/beat-link-trigger
```

Useful options (the first four match the Java version):

| Option | Meaning |
| --- | --- |
| `-o`, `--offline` | Start offline. |
| `-s`, `--show FILE` | Open a show at startup (repeatable). |
| `-c`, `--config FILE` | Use a configuration file (`.bltj`, or a Java-era `.blt`). |
| `--reset FILE` | Write the saved configuration to a file and forget it. |
| `--headless` | Run without a GUI (servers, Raspberry Pi). |
| `--simulate N` | Add N simulated players playing the bundled sample tracks. |
| `--convert FILE` | Convert a Java `.blt` trigger file or `.bls` show to the new JSON formats. |
| `--check` | Compile every expression and report problems. |
| `--report FILE` | Write the expression report as HTML. |
| `--archive SLOT=FILE` | Attach a metadata archive to an Opus Quad USB slot (1-3); repeatable, and remembered. |
| `--create-archive MEDIA` | Archive mounted rekordbox media for the Opus Quad and exit (name the file with `--output`). |

Build without the GUI or MIDI support with
`cargo build --release --no-default-features` (headless only).

Run the tests with `cargo test --workspace`. GitHub Actions runs them on Linux,
macOS and Windows (`.github/workflows/rust.yml`), along with clippy and a
headless build.

## What changed for users

* **Expressions are written in [Rhai](https://rhai.rs), not Clojure.** Rhai is a
  small embedded scripting language; it cannot run Clojure. The same convenience
  values are available with identifier-style names (`beat-number` → `beat_number`,
  `playing?` → `playing`, `beat?` → `is_beat`, `trigger-active?` → `trigger_active`).
  `locals` and `globals` are shared maps (`locals["count"] = 1`, `globals.increment("n")`).
  Functions cover MIDI, OSC, UDP/TCP, player commands (sync, master, fader start,
  on-air), Ableton Link tempo and ignoring devices by name
  (`ignore_device_name("TCS-SHOWKONTROL")`, the equivalent of the Java
  `(.addIgnoredDeviceName device-finder ...)`); the expression editor lists them all.
  Ignored device names can also be saved in the settings (**Network → Ignored Devices…**).
* **Files are JSON.** Triggers save to `.bltj`, shows to `.blsj`. Java-era `.blt`
  and `.bls` files open directly (or convert with `--convert`): every setting,
  track, cue and MIDI mapping is imported, and each Clojure expression is kept,
  shown read-only in the editor, and turned into a commented stub so you can port
  it. The expression report flags every expression still needing a port.
* **Show tracks are still recognized by signature.** The signature algorithm is a
  byte-exact port, so imported shows match the same tracks (verified against the
  signatures stored with the bundled sample tracks).
* **OBS overlay templates use MiniJinja** instead of Selmer. `params.json` keeps
  the same keys, so overlay pages that fetch it keep working. In templates,
  hyphenated keys need brackets (`player["time-played"]`) and the number format
  filter is written `|number_format("%02d")`.

## Ableton Link follow modes

As in beat-carabiner 8.1, the Link timeline can follow the CDJs in two ways.
**Jump Only** (the default) jumps the Link timeline whenever a beat is more than
1.66% of a beat off. **Tempo if Close** only jumps for large divergences (40% of
a beat by default); smaller ones, judged by the median of the last few beats so
network jitter is ignored, are corrected by briefly nudging the Link tempo (by
at most 2%), eased in and out. Choose and tune the mode under **Follow mode** in
the Carabiner Connection window (it replaces the Java version's Ableton Sync
Config show, and is saved with the settings), or from an expression:

```rhai
set_follow_mode("tempo-if-close");                            // defaults
set_follow_mode("tempo-if-close", #{convergence_ms: 3000});   // with parameters
adjust_follow_parameters(#{rolling_beats: 7});                // keep the nudge in progress
let m = get_follow_mode();                                    // m.mode, m.rolling_beats, ...
```

Parameter names are beat-carabiner's with underscores: `jump_beat_threshold`,
`tempo_ms_threshold`, `rolling_beats`, `convergence_ms`, `ramp_ms` (0 for no
ramp), `tempo_change_limit`, and `debug_beats` to log every beat's offsets.

## Opus Quad and XDJ-AZ

**XDJ-AZ.** It works like other players: metadata comes from its dbserver (with
Device Library Plus ids), the beat finder starts automatically when one appears
so its on-air channels are tracked from its beat packets, and Player Status
labels its slots USB 1 and USB 2 (as for the XDJ-XZ).

**Opus Quad.** The Opus Quad has no dbserver, so track information comes from
*metadata archives*: one `.blm` file per USB stick, summarizing its rekordbox
export (database, analysis files and artwork). Create them with
`--create-archive /media/USB --output usb1.blm` or from **Network → Opus Quad
Metadata Archives…**, and attach each to the slot its USB is in (in that window,
with `--archive 1=usb1.blm`, or from an expression with
`attach_metadata_archive(1, "usb1.blm")`). Attached archives are remembered in
the configuration. When an Opus Quad is found while going online, one of two
modes is used, shown in the menu bar and Player Status:

* **rekordbox lighting mode** (the default): we pose as rekordbox asking for
  lighting data. The Opus Quad then sends status for its four decks and, when a
  track loads, its phrase analysis, which is matched against the archives to
  identify the track (the ids it reports cannot be used directly). Tracks
  without phrase analysis cannot be identified. Status packets, beats and tempo
  mastering cannot be sent in this mode.
* **Device Library Plus mode**: with the key for Device Library Plus
  (`exportLibrary.db`, SQLCipher) databases, archives are read from those
  databases and the ids the Opus Quad reports are looked up directly, so we join
  as a normal virtual CDJ. As in beat-link, only one USB (slot 1) is supported
  this way. The key is never built in: enter it in the archives window, or set
  the `BLT_DATABASE_KEY` environment variable. A key entered in the window is
  stored in `device-library-plus.key` next to the preferences file (readable
  only by you on Unix), not in trigger files.

Device Library Plus support needs SQLCipher, which is compiled in (with a
vendored OpenSSL) by the `beat-link` crate's default `device-library-plus`
feature.

## Parity ledger

Status: ✅ ported, ◐ partially ported, ✗ not ported.

### Protocol (`crates/beat-link`, replacing the Java beat-link library)

| Java class(es) | Rust | Status |
| --- | --- | --- |
| `Util`, packet types and header validation | `util.rs` | ✅ |
| `DeviceAnnouncement`, `CdjStatus`, `MixerStatus`, `Beat`, `PrecisePosition` | `packets.rs` | ✅ |
| `DeviceFinder` | `device_finder.rs` | ✅ (Opus Quad announcement fan-out included) |
| `BeatFinder` (beats, precise position, on-air, sync, master handoff, fader start) | `beat_finder.rs` | ✅ |
| `VirtualCdj`: device number claiming (incl. mixer assignment), keep-alives, status, defense | `virtual_cdj.rs` | ✅ |
| `VirtualCdj`: sending status, beats, tempo master handoff, sync, `BeatSender` | `virtual_cdj.rs` | ✅ |
| `VirtualCdj` commands: sync, appoint master, fader start, on-air, load track, load settings, media query | `virtual_cdj.rs` | ✅ |
| `PlayerSettings` | `player_settings.rs` | ✅ |
| `dbserver` (`Field`s, `Message`, `Client`, port discovery) | `dbserver.rs` | ✅ |
| `MetadataFinder`, `BeatGridFinder`, `WaveformFinder`, `ArtFinder`, `AnalysisTagFinder`, `SignatureFinder` | `metadata_finder.rs`, `data.rs` | ✅ merged into one finder producing `TrackData` |
| `TimeFinder` | `time_finder.rs` | ✅ |
| electro `Metronome`/`Snapshot` | `metronome.rs` | ✅ |
| `CueList`, `BeatGrid`, `WaveformPreview`/`Detail`, `TrackMetadata`, ANLZ song structure | `data.rs` | ✅ (three-band waveform rendering simplified) |
| `MenuLoader` (browsing player menus) | — | ✗ |
| crate-digger `Database` (DeviceSQL `export.pdb`) | `pdb.rs` | ✅ tracks, artists, albums, genres, labels, keys, colors, artwork |
| crate-digger `RekordboxAnlz` (`.DAT`/`.EXT`/`.2EX` files) | `data.rs` | ✅ beat grids, cues, waveforms, song structure |
| crate-digger `Archivist` | `archive.rs` (`create_archive`) | ✅ |
| `OpusProvider` (metadata archives, PSSI matching, Device Library Plus SQLite) | `archive.rs` | ✅ (media-details broadcasts for archives not ported) |
| `VirtualRekordbox`, Opus modes of `VirtualCdj` and `CdjStatus` | `virtual_cdj.rs`, `packets.rs` | ✅ rekordbox lighting and Device Library Plus modes |
| XDJ-AZ support (on-air from beats, USB 2 slot, Beatport streaming slot, beat finder start) | `beat_finder.rs`, `packets.rs`, `lib.rs` | ✅ |
| `CrateDigger` NFS download of `export.pdb` from players | — | ✗ (metadata comes from dbservers, or archives for the Opus Quad) |

### Application (`crates/beat-link-trigger`)

| Clojure namespace | Rust | Status |
| --- | --- | --- |
| `BeatLinkTrigger`, `core` (startup, CLI) | `main.rs`, `app.rs` | ✅ |
| `triggers` (matching, enabled filters, activation, MIDI clock, Link, auto-reconnect) | `triggers.rs`, `app.rs`, `gui.rs` | ✅ |
| `expressions`, `expressions.triggers`, `expressions.show` | `expressions.rs` | ◐ Rhai replaces Clojure; most helpers ported |
| `editors` | `gui.rs` editor windows | ◐ plain code editor, no syntax highlighting |
| `carabiner` + beat-carabiner | `carabiner.rs`, `follow.rs`, `gui.rs` | ✅ all sync modes, and both follow modes (Jump Only and Tempo if Close tempo nudging) |
| `players` (Player Status) | `gui.rs` | ◐ no artwork image or scrolling detail waveform in the GUI (the overlay serves both); Opus mode and XDJ-XZ/AZ slot labels included |
| Opus Quad archive management (`players` slot menus, `track-loader/create-metadata-archive`) | `gui.rs` Opus Quad Metadata Archives, `main.rs` | ✅ plus Device Library Plus key entry |
| `show`, `show-cues`, `show-util` | `shows.rs`, `gui.rs` | ◐ runtime and an editor for tracks and cues; no graphical cue painting on the waveform |
| `show-phrases` (phrase triggers) | — | ✗ (song structure data is parsed and available) |
| `overlay` | `overlay.rs` | ✅ (custom fonts route not ported) |
| `playlist-writer` | `playlist.rs` | ✅ on-air only, tempo master only, and auto-split after an idle period |
| `simulator` | `simulator.rs` | ✅ |
| `track-loader` | `gui.rs` Load Track | ◐ by rekordbox ID; no menu browsing |
| `settings-loader` | `gui.rs` Load Settings | ✅ |
| `expression-report` | `report.rs` | ✅ (no in-page edit buttons) |
| `logs` | `logs.rs` | ✅ |
| `prefs`, `settings` | `config.rs`, `legacy.rs` | ✅ JSON, plus Java `.blt`/`.bls` import |
| `menus`, `about`, `help` | `gui.rs` | ◐ the embedded user guide is not bundled |
| `nrepl` | — | ✗ not applicable without Clojure |

## How this rewrite was verified

Unit and integration tests (`cargo test --workspace`, 74 tests) cover packet
round-trips, the dbserver message format, beat grids, cue lists, song structure
unmasking, the metronome, MIDI byte output, OSC, Carabiner's protocol, EDN/`.blt`
import, `.bls` show import, trigger semantics (Any/Master/specific player
matching, On-Air/Custom/Always enabling, activation/deactivation, MIDI clock
start/clock/stop, device loss), show track and cue events, the overlay server and
templates, the playlist CSV, `export.pdb` and ANLZ parsing, metadata archive
creation and attachment (including an encrypted Device Library Plus database),
and archive management from settings and expressions. Three tests are worth
calling out:

* `crates/beat-link/tests/loopback.rs` runs the whole protocol stack on the
  loopback interface against a fake CDJ (keep-alives, status packets, and a fake
  dbserver over TCP): it claims a device number, receives status, recognizes the
  tempo master, fetches metadata and a beat grid, and interpolates the playback
  position.
* `crates/beat-link/tests/opus.rs` does the same against a fake Opus Quad: in
  rekordbox lighting mode it checks the rekordbox impersonation, the fan-out of
  the Opus Quad into four decks, recovery from zeroed status flags, PSSI
  requests and reassembly, and that the matched archive supplies the track's
  metadata; in Device Library Plus mode it checks that the reported ids are
  looked up in the encrypted database.
* `simulator::tests::sample_tracks_load_and_signatures_match_java` computes the
  track signatures of the bundled sample tracks and checks them against the
  signatures the Java `SignatureFinder` stored with them.

The rewrite was also examined with [REA](https://github.com/morluto/rea)
(Reverse Engineer Anything); see [`docs/rust-rewrite/rea-evidence.md`](docs/rust-rewrite/rea-evidence.md)
for what was captured and what it shows.

Not verified here: behavior against real Pioneer/AlphaTheta hardware (including
the Opus Quad and XDJ-AZ), real rekordbox exports (the `export.pdb`, ANLZ and
`exportLibrary.db` fixtures are generated by the tests from the published format
descriptions and the queries beat-link makes), real MIDI devices, a real
Carabiner/Ableton Link session, and macOS/Windows builds.
