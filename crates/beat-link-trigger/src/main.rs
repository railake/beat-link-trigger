//! Command-line entry point. Accepts the same options as the Java version
//! (`--offline`, `--show`, `--config`, `--reset`) plus headless and conversion
//! modes that are handy for servers and scripting.

use beat_link_trigger::app::{App, AppOptions};
use beat_link_trigger::config::{self, Settings};
use beat_link_trigger::{logs, VERSION};
use clap::Parser;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(name = "beat-link-trigger", version = VERSION, about = "Trigger events and automate shows in response to CDJ activity.")]
struct Cli {
    /// Start in offline mode.
    #[arg(short = 'o', long)]
    offline: bool,

    /// Open an additional show after startup (may be repeated).
    #[arg(short = 's', long = "show", value_name = "FILE")]
    shows: Vec<PathBuf>,

    /// Write the saved configuration to a file and forget it.
    #[arg(long, value_name = "FILE")]
    reset: Option<PathBuf>,

    /// Use the specified configuration file (.bltj, or a .blt from the Java version).
    #[arg(short = 'c', long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Run without a graphical user interface.
    #[arg(long)]
    headless: bool,

    /// Device number to claim on the DJ Link network (0 = automatic).
    #[arg(long, default_value_t = 0)]
    device_number: u8,

    /// Add this many simulated players playing the sample tracks.
    #[arg(long, value_name = "N", default_value_t = 0)]
    simulate: u8,

    /// Exit after this many seconds (headless mode); useful for testing.
    #[arg(long, value_name = "SECONDS")]
    run_for: Option<u64>,

    /// Convert a Java .blt trigger file or .bls show to the new JSON format and exit.
    #[arg(long, value_name = "FILE")]
    convert: Option<PathBuf>,

    /// Where to write the file made by --convert or --create-archive (defaults to the
    /// input with a new extension).
    #[arg(long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Summarize mounted rekordbox media (a USB drive, or its PIONEER folder) into a
    /// metadata archive for working with an Opus Quad, then exit.
    #[arg(long, value_name = "MEDIA", conflicts_with = "convert")]
    create_archive: Option<PathBuf>,

    /// Attach a metadata archive to an Opus Quad USB slot (1-3); may be repeated.
    #[arg(long = "archive", value_name = "SLOT=FILE", value_parser = parse_archive_arg)]
    archives: Vec<(u8, PathBuf)>,

    /// Compile every expression in the configuration, report problems, and exit.
    #[arg(long)]
    check: bool,

    /// Write the expression report HTML to a file and exit.
    #[arg(long, value_name = "FILE")]
    report: Option<PathBuf>,

    /// List the audio inputs that sets can be recorded from, and exit.
    #[arg(long)]
    list_audio_inputs: bool,

    /// Start recording the set (audio plus a Markdown tracklist) as soon as we start.
    #[arg(long)]
    record: bool,

    /// Record to this format: wav, aiff, flac or mp3 (remembered).
    #[arg(long, value_name = "FORMAT")]
    record_format: Option<beat_link_trigger::recorder::AudioFormat>,

    /// Record from this audio input, by name (remembered; see --list-audio-inputs).
    #[arg(long, value_name = "NAME")]
    record_input: Option<String>,

    /// Put recordings in this folder (remembered).
    #[arg(long, value_name = "FOLDER")]
    record_to: Option<PathBuf>,

    /// Logging level (error, warn, info, debug, trace).
    #[arg(long, default_value = "info")]
    log_level: log::LevelFilter,

    /// After going online and sharing the collection, load a track onto a deck
    /// (`DECK=TITLE_SUBSTRING`, for example `3=Anti-Brake`) and exit. Implies
    /// `--headless`. Used to live-test LINK export loads.
    #[arg(long, value_name = "DECK=TITLE", value_parser = parse_load_track_arg)]
    load_track: Option<(u8, String)>,
}

fn parse_load_track_arg(arg: &str) -> Result<(u8, String), String> {
    let (deck, title) = arg
        .split_once('=')
        .ok_or("expected DECK=TITLE, for example 3=Anti-Brake")?;
    let deck: u8 = deck.trim().parse().map_err(|_| format!("{deck:?} is not a deck number"))?;
    if !(1..=6).contains(&deck) {
        return Err(format!("deck {deck} is out of range (1-6)"));
    }
    let title = title.trim();
    if title.is_empty() {
        return Err("the title substring is empty".into());
    }
    Ok((deck, title.to_string()))
}

fn parse_archive_arg(arg: &str) -> Result<(u8, PathBuf), String> {
    let (slot, file) = arg
        .split_once('=')
        .ok_or("expected SLOT=FILE, for example 1=usb1.blm")?;
    let slot: u8 = slot
        .trim()
        .parse()
        .map_err(|_| format!("{slot:?} is not a USB slot number"))?;
    if !(1..=beat_link::archive::OPUS_USB_SLOTS).contains(&slot) {
        return Err(format!(
            "the Opus Quad has USB slots 1 to {}",
            beat_link::archive::OPUS_USB_SLOTS
        ));
    }
    Ok((slot, PathBuf::from(file)))
}

fn create_archive(media: &Path, output: Option<&PathBuf>) -> Result<PathBuf, String> {
    let out = match output {
        Some(o) => o.clone(),
        None => {
            let name = media
                .canonicalize()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .filter(|n| !n.eq_ignore_ascii_case("PIONEER"))
                .unwrap_or_else(|| "metadata".into());
            PathBuf::from(format!("{name}.{}", beat_link::archive::ARCHIVE_EXTENSION))
        }
    };
    let mut last_percent = u64::MAX;
    beat_link::archive::create_archive(media, &out, |done, total| {
        let percent = (done * 100).checked_div(total).unwrap_or(100);
        if percent / 10 != last_percent / 10 {
            last_percent = percent;
            println!(
                "Archiving {}: {percent}% ({} of {} KB)",
                media.display(),
                done / 1024,
                total / 1024
            );
        }
        true
    })
    .map_err(|e| e.to_string())?;
    Ok(out)
}

fn convert(input: &PathBuf, output: Option<&PathBuf>) -> Result<PathBuf, String> {
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext {
        "blt" => {
            let s = Settings::load(input).map_err(|e| e.to_string())?;
            let out = output
                .cloned()
                .unwrap_or_else(|| input.with_extension(config::TRIGGER_FILE_EXTENSION));
            s.save(&out).map_err(|e| e.to_string())?;
            Ok(out)
        }
        "bls" => {
            let show = beat_link_trigger::shows::Show::load(input).map_err(|e| e.to_string())?;
            let out = output.cloned().unwrap_or_else(|| {
                input.with_extension(beat_link_trigger::shows::SHOW_FILE_EXTENSION)
            });
            show.save(&out).map_err(|e| e.to_string())?;
            Ok(out)
        }
        _ => Err(format!(
            "Don't know how to convert {:?}; expected a .blt or .bls file",
            input
        )),
    }
}

/// Read the configuration to start with. A `.blt` from the Java version only holds
/// triggers and a few settings, so it is imported on top of the saved preferences
/// rather than resetting everything else to defaults.
fn load_configuration(path: &Path, prefs: &Path) -> std::io::Result<Settings> {
    if path.extension().is_some_and(|e| e == "blt") {
        let base = Settings::load(prefs).unwrap_or_default();
        return beat_link_trigger::legacy::import_blt_onto(path, base);
    }
    Settings::load(path)
}

/// The saved preferences can't be read (perhaps cut short by a crash): keep them
/// under another name for inspection and start with defaults, as the Java version
/// did, rather than refusing to start.
fn set_aside_unreadable_preferences(path: &Path, e: &std::io::Error) -> Settings {
    let aside = path.with_extension("bltj.corrupt");
    match std::fs::rename(path, &aside) {
        Ok(()) => log::error!(
            "Unable to read preferences {}: {e}; moved them to {} and starting with defaults.",
            path.display(),
            aside.display()
        ),
        Err(re) => log::error!(
            "Unable to read preferences {}: {e} (and unable to move them aside: {re}); starting with defaults.",
            path.display()
        ),
    }
    Settings::default()
}

fn main() {
    let cli = Cli::parse();
    logs::init(cli.log_level, logs::log_file_path());
    log::info!("Beat Link Trigger {VERSION} starting.");

    if cli.list_audio_inputs {
        match beat_link_trigger::recorder::Recorder::input_devices() {
            Ok(inputs) if inputs.is_empty() => println!("No audio inputs found."),
            Ok(inputs) => {
                for d in inputs {
                    let rates = d
                        .sample_rates
                        .iter()
                        .map(|r| r.to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let default = if d.is_default {
                        " (system default)"
                    } else {
                        ""
                    };
                    println!(
                        "{}{default}: {} channel(s), {} Hz by default; supports {rates} Hz",
                        d.name, d.channels, d.default_rate
                    );
                }
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if let Some(media) = &cli.create_archive {
        match create_archive(media, cli.output.as_ref()) {
            Ok(out) => {
                println!("Wrote metadata archive {}", out.display());
                return;
            }
            Err(e) => {
                eprintln!("Unable to create metadata archive: {e}");
                std::process::exit(1);
            }
        }
    }
    if cli.output.is_some() && cli.convert.is_none() {
        eprintln!("--output is used with --convert or --create-archive");
        std::process::exit(1);
    }

    if let Some(input) = &cli.convert {
        match convert(input, cli.output.as_ref()) {
            Ok(out) => {
                println!("Converted {} to {}", input.display(), out.display());
                return;
            }
            Err(e) => {
                eprintln!("Conversion failed: {e}");
                std::process::exit(1);
            }
        }
    }

    let prefs = config::default_preferences_path();
    if let Some(reset) = &cli.reset {
        match std::fs::copy(&prefs, reset) {
            Ok(_) => {
                let _ = std::fs::remove_file(&prefs);
                println!(
                    "Wrote saved configuration to {} and reset it.",
                    reset.display()
                );
            }
            Err(e) => println!(
                "--reset: unable to save configuration from {}: {e}",
                prefs.display()
            ),
        }
    }

    let config_path = cli.config.clone().unwrap_or(prefs.clone());
    let mut settings = if config_path.exists() {
        match load_configuration(&config_path, &prefs) {
            Ok(s) => s,
            Err(e) if cli.config.is_none() => set_aside_unreadable_preferences(&config_path, &e),
            Err(e) => {
                eprintln!(
                    "Unable to read configuration {}: {e}",
                    config_path.display()
                );
                std::process::exit(1);
            }
        }
    } else {
        if cli.config.is_some() {
            eprintln!("--config: file {} does not exist", config_path.display());
            std::process::exit(1);
        }
        Settings::default()
    };
    for s in &cli.shows {
        if !settings.shows.contains(s) {
            settings.shows.push(s.clone());
        }
    }

    for (slot, path) in &cli.archives {
        settings.metadata_archives.insert(*slot, path.clone());
    }
    if let Some(format) = cli.record_format {
        settings.recorder.format = format;
    }
    if let Some(input) = &cli.record_input {
        settings.recorder.device = Some(input.clone());
    }
    if let Some(folder) = &cli.record_to {
        settings.recorder.folder = Some(folder.clone());
    }
    let options = AppOptions {
        device_number: cli.device_number,
        database_key: config::load_database_key(),
        ..Default::default()
    };
    let app = App::new(settings.clone(), options);
    if config_path
        .extension()
        .map(|e| e == "bltj")
        .unwrap_or(false)
    {
        *app.settings_path.write() = Some(config_path.clone());
    }

    if cli.check {
        let mut problems = 0;
        for (kind, err) in app.triggers.global_errors.read().iter() {
            println!("Global {kind} expression: {err}");
            problems += 1;
        }
        for v in app.triggers.views() {
            for (kind, err) in &v.errors {
                println!(
                    "Trigger {} ({}) {kind} expression: {err}",
                    v.index + 1,
                    v.config.comment
                );
                problems += 1;
            }
        }
        println!(
            "{} trigger(s) checked, {problems} problem(s).",
            app.triggers.len()
        );
        app.shutdown();
        std::process::exit(if problems > 0 { 2 } else { 0 });
    }

    if let Some(report) = &cli.report {
        if let Err(e) = std::fs::write(report, app.expression_report()) {
            eprintln!("Unable to write report: {e}");
            std::process::exit(1);
        }
        println!("Wrote expression report to {}", report.display());
        app.shutdown();
        return;
    }

    for _ in 0..cli.simulate {
        if let Some(n) = app.simulator.add_player() {
            let track = usize::from(n - 1) % beat_link_trigger::simulator::sample_tracks().len();
            app.simulator.update(n, |p| {
                p.track = Some(track);
                p.playing = true;
            });
        }
    }

    #[cfg(feature = "gui")]
    let headless = cli.headless || cli.load_track.is_some();
    #[cfg(not(feature = "gui"))]
    let headless = true;

    // With a window, give up after a while and offer Reconnect; headless, nobody
    // can press it, so keep looking for the network until it appears.
    if !cli.offline {
        if headless {
            app.stay_online();
        } else {
            app.go_online();
        }
    }

    if cli.record {
        match app.start_recording() {
            Ok(path) => println!("Recording to {}", path.display()),
            Err(e) => {
                eprintln!("Unable to start recording: {e}");
                if headless {
                    app.shutdown();
                    std::process::exit(1);
                }
            }
        }
    }

    if let Some((deck, title)) = &cli.load_track {
        let code = run_load_track_test(&app, *deck, title);
        log::info!("Shutting down.");
        app.shutdown();
        std::process::exit(code);
    }

    if headless {
        run_headless(&app, cli.run_for);
    } else {
        #[cfg(feature = "gui")]
        if let Err(e) = beat_link_trigger::gui::run(app.clone(), cli.simulate > 0, cli.simulate > 0)
        {
            eprintln!("Unable to start the user interface ({e}); running headless. Use --headless to skip the GUI.");
            if !cli.offline {
                app.stay_online();
            }
            run_headless(&app, cli.run_for);
        }
    }

    log::info!("Shutting down.");
    if let Some(r) = app.stop_recording() {
        let files = r
            .audio_files
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "Recorded {} ({} tracks): {files}; tracklist {}",
            beat_link_trigger::recorder::tracklist::format_timestamp(r.length_secs),
            r.tracks,
            r.tracklist_file.display()
        );
    }
    // Like the Java version, the working state is kept in the preferences; files
    // passed with --config are only written by an explicit Save.
    if let Err(e) = app.save(Some(&prefs)) {
        log::warn!("Unable to save configuration: {e}");
    }
    app.shutdown();
}

/// Go online, wait for LINK sharing, load a collection track onto a deck, and
/// return a process exit code (0 loaded, 2 failed).
fn run_load_track_test(app: &Arc<App>, deck: u8, needle: &str) -> i32 {
    use beat_link::packets::TrackSourceSlot;
    use beat_link_trigger::rekordbox::loader::{DeckLoader, LoadStatus};
    use beat_link_trigger::rekordbox::share::ShareStatus;
    use std::time::Instant;

    app.share.set_enabled(true);
    println!("Waiting for LINK sharing…");
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut number = None;
    while Instant::now() < deadline {
        match app.share.status() {
            ShareStatus::Sharing { number: n, tracks } => {
                println!("Shared as LINK device {n} ({tracks} tracks).");
                number = Some(n);
                break;
            }
            ShareStatus::Problem(why) => {
                eprintln!("Sharing failed: {why}");
                return 1;
            }
            other => println!("  {}", other.describe()),
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    let Some(number) = number else {
        eprintln!("Timed out waiting for LINK sharing.");
        return 1;
    };
    // Players mount NFS just after presence; status packets may arrive a moment later.
    let status_deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < status_deadline {
        if app.link.virtual_cdj.latest_cdj_status(deck).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if app.link.virtual_cdj.latest_cdj_status(deck).is_none() {
        let seen: Vec<String> = app
            .link
            .virtual_cdj
            .latest_status()
            .into_iter()
            .filter_map(|u| u.as_cdj().map(|s| format!("{}:{}", s.device_number(), s.device_name())))
            .collect();
        eprintln!(
            "Deck {deck} has not sent status yet (seen: [{}]).",
            seen.join(", ")
        );
        return 1;
    }
    println!("Deck {deck} is on the network; waiting a moment for NFS mounts…");
    std::thread::sleep(Duration::from_secs(3));

    let Some(library) = app.share.library() else {
        eprintln!("No collection library after sharing started.");
        return 1;
    };
    let needle_l = needle.to_lowercase();
    let Some(track) = library.tracks.iter().find(|t| t.title.to_lowercase().contains(&needle_l)).cloned() else {
        eprintln!("No track title contains {needle:?}.");
        return 1;
    };
    let analysis = {
        let share = library
            .source
            .parent()
            .map(|folder| folder.join("share"));
        let rel = track.analysis_path.trim().trim_start_matches(['/', '\\']);
        share
            .filter(|_| !rel.is_empty())
            .map(|folder| folder.join(rel))
    };
    println!(
        "Loading “{}” by {} (id {}) onto deck {deck}…",
        track.title, track.artist, track.id
    );
    println!(
        "  analysis={} exists={} file_size_db={} on_disk={}",
        track.analysis_path,
        analysis.as_ref().is_some_and(|p| p.is_file()),
        track.file_size,
        std::fs::metadata(&track.location)
            .map(|m| m.len().to_string())
            .unwrap_or_else(|_| "?".into())
    );

    let loader = DeckLoader::new(app.link.clone(), Some(app.share.clone()));
    if !loader.load(deck, &track) {
        eprintln!("A load is already under way.");
        return 1;
    }
    let wait = Instant::now() + Duration::from_secs(20);
    let mut final_status = LoadStatus::Idle;
    while Instant::now() < wait {
        final_status = loader.status();
        match &final_status {
            LoadStatus::Working(msg) => println!("  … {msg}"),
            LoadStatus::Done(msg) => {
                println!("{msg}");
                break;
            }
            LoadStatus::Failed(msg) => {
                eprintln!("{msg}");
                break;
            }
            LoadStatus::Idle => {}
        }
        std::thread::sleep(Duration::from_millis(400));
    }

    // Give the deck a moment to settle into cued / emergency-loop / playing.
    std::thread::sleep(Duration::from_secs(2));
    if let Some(s) = app.link.virtual_cdj.latest_cdj_status(deck) {
        println!(
            "Deck {deck} reports source player={} slot={:?} id={} playing={} state={:?}",
            s.track_source_player,
            s.track_source_slot,
            s.rekordbox_id,
            s.is_playing(),
            s.play_state_1
        );
        if s.play_state_1 == beat_link::packets::PlayState1::EmergencyLoop {
            eprintln!("FAIL: deck {deck} is in emergency loop (usually a missing/unusable beat grid).");
            return 3;
        }
        if s.rekordbox_id.to_string() == track.id
            && s.track_source_player == number
            && s.track_source_slot == TrackSourceSlot::Collection
        {
            println!("PASS: deck {deck} loaded from LINK collection device {number}.");
            return 0;
        }
    }
    if matches!(final_status, LoadStatus::Done(_)) {
        println!("Load command finished, but the deck has not confirmed the shared-collection source yet.");
        return 2;
    }
    2
}

fn run_headless(app: &Arc<App>, run_for: Option<u64>) {
    static STOP: AtomicBool = AtomicBool::new(false);
    let _ = ctrlc_handler(&STOP);
    let started = std::time::Instant::now();
    let mut last_report = std::time::Instant::now() - Duration::from_secs(60);
    while !STOP.load(Ordering::SeqCst) {
        if let Some(secs) = run_for {
            if started.elapsed() >= Duration::from_secs(secs) {
                break;
            }
        }
        if last_report.elapsed() >= Duration::from_secs(10) {
            last_report = std::time::Instant::now();
            let tripped: Vec<String> = app
                .triggers
                .views()
                .iter()
                .filter(|v| v.tripped)
                .map(|v| (v.index + 1).to_string())
                .collect();
            let recording = app.recorder.status();
            let recording = if recording.recording {
                let skipped = if recording.skipped_secs > 0.0 {
                    format!(", input skipped {:.1} s", recording.skipped_secs)
                } else {
                    String::new()
                };
                format!(
                    "; recording {} ({} tracks{skipped})",
                    beat_link_trigger::recorder::tracklist::format_timestamp(
                        recording.elapsed_secs
                    ),
                    recording.tracks.len()
                )
            } else {
                String::new()
            };
            log::info!(
                "{:?}; devices: {}; tripped triggers: [{}]{recording}",
                app.online_state(),
                app.devices()
                    .iter()
                    .map(|d| d.number.to_string())
                    .collect::<Vec<_>>()
                    .join(","),
                tripped.join(",")
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Install a SIGINT/SIGTERM handler that sets `flag` (Unix only; elsewhere Ctrl-C
/// simply terminates the process).
fn ctrlc_handler(flag: &'static AtomicBool) -> Result<(), ()> {
    #[cfg(unix)]
    {
        use std::sync::OnceLock;
        static FLAG: OnceLock<&'static AtomicBool> = OnceLock::new();
        let _ = FLAG.set(flag);
        extern "C" fn handle(_: i32) {
            if let Some(f) = FLAG.get() {
                f.store(true, Ordering::SeqCst);
            }
        }
        // SAFETY: installing a signal handler that only stores to an atomic flag.
        unsafe {
            libc_signal(2, handle);
            libc_signal(15, handle);
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = flag;
        Err(())
    }
}

#[cfg(unix)]
unsafe fn libc_signal(sig: i32, handler: extern "C" fn(i32)) {
    extern "C" {
        fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
    }
    signal(sig, handler);
}
