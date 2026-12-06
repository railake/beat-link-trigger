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

Requires Rust 1.85 or newer for the default build (the GUI needs 1.81 and MP3
recording 1.85; a `--no-default-features` build still needs only 1.80). On Linux
the MIDI, GUI and set recording features need the ALSA development headers at
build time (`libasound2-dev`) and an X11 or Wayland desktop at run time. MP3
recording compiles the LAME encoder from source, so a C compiler is needed too.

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
| `--record` | Start recording the set as soon as the app starts (see [Recording sets](#recording-sets)). |
| `--record-format FORMAT` | `wav`, `aiff`, `flac` or `mp3`; remembered. |
| `--record-input NAME` | The audio input to record from (part of its name is enough); remembered. |
| `--record-to FOLDER` | Where recordings go; remembered. |
| `--list-audio-inputs` | List the audio inputs, their channels and sample rates, and exit. |

Build without the GUI, MIDI or set recording with
`cargo build --release --no-default-features` (headless only); add
`--features recording` to keep recording.

Run the tests with `cargo test --workspace`.

On macOS the firewall asks once whether `beat-link-trigger` may accept incoming
connections; allow it, or no DJ Link packets arrive. Quit rekordbox first: it holds
the DJ Link ports (UDP 50000–50002) on the same computer, and BLT says so when it
cannot bind them.

To see exactly what your players and mixer send, run the protocol probe. It joins
as an ordinary virtual CDJ (device 7 or above, sending only keep-alives) and
reports every device, the interface each is heard on, the first packet of each
kind and size, flag and on-air changes, loaded track metadata, unrecognized
packet types, and packet rates:

```bash
cargo run --release -p beat-link --example probe -- 60 --dump packets.txt
```

## What changed for users

* **Expressions are written in [Rhai](https://rhai.rs), not Clojure.** Rhai is a
  small embedded scripting language; it cannot run Clojure. The same convenience
  values are available with identifier-style names (`beat-number` → `beat_number`,
  `playing?` → `playing`, `beat?` → `is_beat`, `trigger-active?` → `trigger_active`).
  `locals` and `globals` are shared maps (`locals["count"] = 1`, `globals.increment("n")`).
  Functions cover MIDI, OSC, UDP/TCP, player commands (sync, master, fader start,
  on-air) and Ableton Link tempo; the expression editor lists them all.
* **Everyday automation is a set of one-tap pads.** The Triggers page opens on
  pads you tap to switch on, grouped like the decks' own features:
  * **Decks:** Auto Master (the deck you start becomes tempo master), Auto Sync,
    Auto On Air, and Play Next (when one deck stops, a chosen deck starts).
  * **Lights & Visuals:** Beat Flash, Bar Flash, Phrase Flash (every 8, 16 or 32
    bars) and On Air Lights (one light per deck). On macOS and Linux the app
    offers its own virtual MIDI source named "Beat Link Trigger", so lights work
    without the IAC Driver or loopMIDI; lighting apps pick that input and use
    each pad's Test button for MIDI Learn. Hardware such as the mixer is never
    picked for you; "Send elsewhere…" still opens the full connection picker.
  * **Tempo & Recording:** MIDI Clock, Auto Record, and a shortcut to Ableton
    Link.

  Each pad is an ordinary trigger saved in the file (`feature:` ids, see
  `features.rs`). Switching a pad off keeps its settings, and "Make an editable
  copy" opens it as a trigger of your own.
* **Your own triggers start by asking what you want**, then edit as a sentence:
  * **When** a deck (a given one, any, the tempo master, or each deck on its own)
    plays, goes on air, becomes master, reaches a beat, downbeat or phrase, or
    loads a track.
  * **Only if** its conditions hold: on air, master, synced or playing (or not),
    a tempo range, or a track field such as the title or artist containing some
    text.
  * **Then** a list of actions: MIDI notes, controllers, program changes and clock,
    OSC messages filled in with deck and track details, Ableton Link sync,
    starting or stopping the set recording, and commands to the decks themselves
    (play, stop, sync, become master, on or off air, load a My Settings preset).
    One-off actions choose whether they happen as the event starts or ends.

  New triggers open a short picker (beat flash, play-next, track loaded, auto
  record, or from scratch). The editor is one "When … then …" card, with the
  whole trigger written out above it in plain words ("When Deck 1 stops
  playing: play Deck 2."). "Any deck" watches each deck on its own, except for
  beats and for actions held on while a deck plays, which follow one deck at a
  time. Code is still there, under the ••• menu, as Custom Code; the sidebar
  calls the globals page Shared Code. Classic triggers convert as they load: the
  message becomes the first action, and the On-Air and Custom modes become
  conditions.

  One-off actions fire only when a deck does something while BLT is watching.
  Editing a trigger, switching it on or off, opening a file or going online
  mid-set never fires them. Held notes, controllers, clock and Link do follow
  the decks' state at those moments.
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
* **BLT always uses a real player number when one is free.** There is no "Use
  Real Player Number?" option any more; old files that set it still load, and
  the setting is ignored. Only players 1–4 can send status, become tempo master
  and use Full Link sync, so BLT behaves like this:
  * It takes the highest free number from 4 down to 1, which leaves the low
    numbers for players that join later. When all four are in use it uses 7 or
    above. It never takes 5 or 6, which CDJ-3000s use on six-channel mixers.
  * Real players come first. If a player claims the number BLT is using (for
    example one with a fixed number, or one the mixer numbers by its port), BLT
    gives it up and claims another while staying online. The number it gave up
    is off-limits for 20 seconds.
  * While on 7 or above, BLT moves to a number from 1–4 once it has been free
    for a minute. The wait gives a rebooting player time to get its number back.
  * The connection popover says which player BLT is acting as, or why it isn't
    one. A device number given with `--device-number` is used as given and
    defended, as before.

## Opus Quad and XDJ-AZ

**XDJ-AZ.** It works like other players: metadata comes from its dbserver (with
Device Library Plus ids), the beat finder starts automatically when one appears
so its on-air channels are tracked from its beat packets, and the decks label
its slots USB 1 and USB 2 (as for the XDJ-XZ).

**Opus Quad.** The Opus Quad has no dbserver, so track information comes from
*metadata archives*: one `.blm` file per USB stick, summarizing its rekordbox
export (database, analysis files and artwork). Create them with
`--create-archive /media/USB --output usb1.blm` or on the **Opus Quad Archives**
page (in the sidebar, under Players), and attach each to the slot its USB is in
(on that page, with `--archive 1=usb1.blm`, or from an expression with
`attach_metadata_archive(1, "usb1.blm")`). Attached archives are remembered in
the configuration. When an Opus Quad is found while going online, one of two
modes is used, shown in the connection popover and the deck details:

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
  this way. The key is never built in: enter it on the Opus Quad Archives page,
  or set the `BLT_DATABASE_KEY` environment variable. A key entered there is
  stored in `device-library-plus.key` next to the preferences file (readable
  only by you on Unix), not in trigger files.

Device Library Plus support needs SQLCipher, which is compiled in (with a
vendored OpenSSL) by the `beat-link` crate's default `device-library-plus`
feature.

## rekordbox Collection (loading tracks from your collection)

**rekordbox → Collection**, at the top of the sidebar, shows your rekordbox 6
or 7 collection the way rekordbox lays it out, so you can find a track and load
it onto a deck without touching the player. Pick the **Library** deck view to
give it the whole window.

* **Source list (left):** Collection; Playlists, with folders (selecting a
  folder shows every track in the lists inside it) and intelligent playlists
  (worked out from their rules, which show when you hover); My Tag, by category,
  with track counts; Related Tracks for the selected track; Hot Cue Bank Lists;
  Histories; and Sampler.
* **Track list (middle):** choose any of 36 columns from **Columns ▾** (title,
  artist, album, genre, BPM, key, rating, color, time, date added, My Tag,
  comments, label, remixer, bitrate, file location, hot and memory cue counts,
  and more); your choice is remembered. Click a heading to sort, and click it
  again to reverse. Playlists, histories and banks start in their own order (the
  `#` column). **Search** matches every word you type across title, artist,
  album, genre, label, comments and the other text fields. **Filter** narrows
  the list by My Tag (all or any), minimum rating, track colors, a BPM range,
  keys, and keys that mix harmonically with a chosen key (Camelot, Open Key and
  classic notation are all understood).
* **Inspector (right):** a button for each deck, every field of the selected
  track, its My Tags (click one to list every track with it), its hot cues,
  memory cues and loops, and the playlists it is in.

**Sharing with the players (LINK).** While Beat Link Trigger is online, it
offers the collection to the players over the network the way rekordbox's
export mode LINK does (`beat_link::link_export`, `rekordbox/share.rs`), so no
USB or SD export is needed: the players list it under LINK as "Beat Link
Trigger" and can browse it themselves (artist, album, track, key, playlists
including intelligent ones, histories and search), and they load the audio
files, beat grids, waveforms, cues and artwork straight from where rekordbox
keeps them on this computer, read-only. It joins as device 17 (or 18), as
rekordbox does, so it never takes a player number. The **LINK** switch in the
page header turns it off or on (remembered), and the status line shows how it
is going. rekordbox uses the same network ports (12523, 2049, 50111), so it must
be closed while the collection is shared here; if it was open, quit it and click
**Try Again**. Tracks that are not files on this computer (streaming services)
are not shared. This was built from the protocol rekordbox speaks, as
implemented in rbxport, and has not been tried on real players yet.

**Loading.** Double-click a track to load it onto the deck you last used,
right-click it to pick a deck, or click a deck number in the inspector. When the
collection is being shared, the deck is told to load the track from it
directly. Otherwise tracks load from the rekordbox USB or SD media in the
players: the first load from a USB or SD reads its track list (a few seconds for
a large export), the track is matched by title and artist (and by length if
several match), and the deck is told to load it. The status line says when the
deck has loaded it, or why not (offline, the deck is missing, sharing is not
running, or the track isn't on any media in the players). Track lists are
re-read when media is ejected, or with **Forget Media**.

**Reading the database.** The collection is read, never changed, from a
temporary copy of `master.db`, so rekordbox can stay open; **Reload** picks up
later changes. rekordbox encrypts this database, but no key has to be entered:
as rekordbox does (and as rbxport does), we unwrap the passphrase rekordbox's
agent keeps in `rekordboxAgent/storage/options.json` (`dp`, Blowfish-wrapped
under a fixed key), and when there is no agent, as for a library on a drive or
on a computer without rekordbox, the wrapped value every rekordbox 6 and 7
installation writes (`rekordbox/passphrase.rs`). For a database neither opens,
enter another key under **Database** (it is then stored in
`rekordbox-database.key` next to the preferences file, readable only by you on
Unix) or set the `BLT_REKORDBOX_KEY` environment variable; it is tried first,
then rekordbox's. The same panel lets you choose another `master.db`. The page's settings (database, columns, deck, LINK sharing) are kept in
`rekordbox-browser.json` next to the preferences file.

**Limits.** rekordbox doesn't document intelligent playlist or Related Tracks
rules, so they are interpreted from how rekordbox stores them: "greater/less
than" are strict, "in range" includes both ends, and "(unassigned)" means the
field is empty. Checked against a real collection of 3,819 tracks, intelligent
playlists and My Tag counts matched rekordbox's. Related Tracks may differ
slightly. Rule conditions that aren't understood are ignored and listed when you
hover over the playlist. Building without the default `rekordbox` feature keeps
the page but it can't read the database. Loading onto real players has not been
tested yet.

## Player Media (browsing the USB and SD in the players)

**rekordbox → Player Media** shows the rekordbox library on every USB stick
and SD card in the players, and loads its tracks onto any deck, with no
rekordbox, database key or collection on this computer. It is browsed like the
Collection page: the same track list (columns, sorting, search and the rating,
color, BPM and key filters), the inspector with a button for each deck, and a
source list that starts with the media in the players (for example
**CDJ-3000 · 2 · USB**, with its track count), then that media's Collection,
Playlists (with folders) and Histories.

**Reading the media.** While the page is open, each newly mounted media is
read in the background. As Java beat-link's CrateDigger does, BLT downloads the
media's `PIONEER/rekordbox/export.pdb` over NFS from the player holding it
(`beat-link/src/nfs.rs`: NFS version 2 over UDP, with export paths and names in
UTF-16LE, and smaller reads if large replies go missing), so every column the
export holds is shown. If NFS is blocked, or the media has no `export.pdb` (an
export made only as Device Library Plus), the player's database server menus are
browsed instead, as another player would: that gives every track's title and
artist and the playlist tree, and the status line says what is missing. A
media's library is forgotten when it is ejected or BLT goes offline; **Reload**
reads it again.

**Loading.** Double-click a track, right-click it, or use the inspector's deck
buttons. Tracks are listed with the ids they have on that media, so the deck is
told to load exactly that track, from that player and slot, with no matching by
title. Any deck linked to the player holding the media can load it. Opus Quad
media isn't listed (it has no NFS or database server; use its archives).
Browsing real players has not been tested yet.

## DJM-A9, CDJ-3000X and CDJ-2000NXS2 (tested on hardware)

Tested on macOS against a DJM-A9 (firmware reporting device 33) with two
CDJ-2000NXS2s (players 1 and 4) and two CDJ-3000Xs (players 2 and 3, firmware
1.41), linked over Ethernet. The probe and BLT joined as device 7, and once as 5.

Problems found on the hardware and fixed:

* **Wrong network interface.** A Mac often has two interfaces with link-local
  (169.254/16) addresses, for example the DJ Link Ethernet and a USB or
  Thunderbolt adapter, and both "match" the players' subnet. BLT used to take the
  first match. When that was the wrong one, it saw announcements and beats but no
  status packets at all. Beat Link now records the interface each packet arrives
  on (`IP_PKTINFO`). It chooses the interface the devices are actually heard on,
  pins its sockets to it (`IP_BOUND_IF` on macOS, `SO_BINDTODEVICE` on Linux),
  and drops duplicate copies that arrive on other interfaces.
* **Truncated CDJ-3000X status.** CDJ-3000X status packets are 0x480 bytes
  (length field 0x45c), beyond the 1024-byte receive buffer, so they arrived
  cut short. Every DJ Link socket now reads up to 2048 bytes.
* **Placeholder MAC address.** macOS hides real MAC addresses from unsigned
  programs (it reports `02:00:00:00:00:00`), so every copy of BLT announced the
  same one. When the real address is unavailable, a locally administered address
  derived from the interface's IP address is announced instead.

Verified working:

* Device discovery and number claiming.
* Status from all four players.
* Beats.
* CDJ-3000X precise positions, about 33 per second per playing deck.
* Tempo master tracking.
* Six-channel on-air reports from the DJM-A9. Both the CDJ-3000Xs and the
  CDJ-2000NXS2s set their own on-air flag from it, so On-Air triggers work on
  every deck.
* Metadata from tracks on a CDJ-3000X's SD card: title, artist, beat grid,
  waveforms, phrase analysis, artwork and cue lists, fetched in about 0.2 s.

Device behavior to know about (none of it is in the published protocol analysis):

* **The DJM-A9 never sends mixer status packets** (type 0x29) to a virtual CDJ,
  so it never appears as a tempo master or in mixer-status-based triggers.
* **DJM-A9 on-air report.** It goes to port 50001 as type 0x03 (0x35 bytes),
  about 3.4 times a second. It carries channels 1–4 at 0x24–0x27 and 5–6 at
  0x2d–0x2e; these follow the faders.
* **DJM-A9 audio-signal bytes.** Bytes 0x28–0x2b are per-channel "audio present"
  flags. With channel 1's fader up and nothing playing on deck 1, 0x24 was 1 but
  0x28 was 0. They also drop out during quiet passages. Byte 0x2c is the same
  for the master output: it went to 0 when no channel had audio. These are not
  interpreted yet.
* The DJM-A9 sometimes sends an undocumented type 0x30 packet (0x24 bytes, no
  payload) to port 50002 once a second; it is ignored.
* **CDJ-3000X track ids appear 6–8 s after BLT joins.** Each CDJ-3000X first sends
  14 undocumented type 0x80 packets to port 50002 (every 250 ms). They name the
  player and our device number. No reply format is known, so none is sent. Until
  about 3–5 s after the last of them, its status reports no track loaded, so
  track-based triggers and metadata start only then. A legacy 0x124-byte status
  packet sometimes arrives first and reports the track in slot 7 instead of 2.
* Asked for the cue list of a track that has no cues, a CDJ-3000X replies with
  status 50 and an empty list, to both the extended and the legacy request.

## Recording sets

New in the Rust version: the **Set Recorder** page (under Sync & Outputs) records
the mix from any audio input (a mixer's USB audio, or an interface fed from the
booth or record output) to **WAV, AIFF, FLAC or MP3**, and writes a Markdown
tracklist next to the audio.

* **Files.** Each recording is named from its start time and a name you choose,
  for example `2026-12-04 21-30 Set.flac` and `2026-12-04 21-30 Set.md`, in
  `Music/Beat Link Trigger Recordings` unless you pick another folder. WAV and
  AIFF are 16- or 24-bit PCM (plain PCM headers, which CDJs read), with headers
  brought up to date every 5 seconds so a crash still leaves a playable file, and
  are split into `… part 2` files before they reach 4 GB. FLAC is lossless, about
  half the size. MP3 is constant bitrate (128–320 kbit/s), at 48 kHz or less.
* **Input.** Choose the input, a stereo pair or mono channel, and the sample rate
  (by default the input's own rate, so recording does not change it under other
  apps). Mixers send several signals over USB; **Check Levels** opens the input
  without recording so the meters show which channels carry the mix. The meters
  warn about clipping and silence.
* **The tracklist.** A track goes in once it has been heard for 30 seconds
  (adjustable), at the time it started, measured on the recording's own clock so
  it matches the audio. Pausing and resuming the same track keeps one entry. When
  a DJM mixer reports on-air channels, a track counts only while it is on the air;
  without one, any playing track counts. Each entry gives the time in the
  recording, the time of day, artist, title, BPM, key, the deck, and the source
  it was loaded from (which player's USB or SD card, or rekordbox on a computer).
  When the tracks came from more than one source, the list gets a Source column
  and a summary of how many tracks came from each.
* **Skipped audio.** Some USB audio interfaces drop whole stretches of audio when
  the connection is struggling (a DJM-A9 on macOS lost a third of its audio while
  the computer was busy). The recorder finds those gaps from the capture
  timestamps and records silence in their place, so the recording stays as long as
  the set and the tracklist's times stay right; the page, the log and the
  tracklist say how much was skipped. If it happens, try another cable or USB
  port, avoid hubs, and close other apps using the interface.
* **Automation.** Expressions can call `start_recording()` and `stop_recording()`,
  and `--record` starts recording at launch (headless too). The headless status
  line shows the recording time and track count.
* **macOS.** The first recording asks for microphone access for Beat Link Trigger
  (or the terminal that started it). If the meters never move, allow it in System
  Settings → Privacy & Security → Microphone.
* **Licensing.** MP3 encoding uses LAME, which is LGPL-licensed and statically
  linked. Anyone distributing builds should meet the LGPL's terms for it, or build
  without the `recording` feature.

## Mixer view

New in the Rust version: the **Mixer** page (under Players) shows every fader,
knob, button and effect a supported mixer reports over USB MIDI. The DJM-A9 panel
is laid out from its top-panel drawing and from product photos (headphones B LEVEL
clear of the EQ CURVE row). The DJM-V10 uses the same family of panel with six
channels, isolator, master filter and send FX; the DJM-900NXS2 drops dual
headphones and Color Lock; the Allen & Heath Xone:96 has its own X/Y panel. When
the page is wider than the panel, the activity log sits beside it.

* **Where the values come from.** The mixer's USB MIDI output, which BLT only
  listens to (it sends the mixer nothing). Connect the mixer's USB port; the page
  picks the first MIDI input named after a DJM or Xone, or choose one. The mixer
  sends a control only when it moves, so every control starts blank and fills in
  the first time it is touched. BLT never guesses a value: a control that has not
  reported is drawn without a pointer or cap, and hovering any control gives its
  value. Controls the drawing has no place for are listed under it, and an activity
  log decodes each message.
* **The mixer's MIDI ON/OFF button must be lit.** A DJM-A9 (and other DJMs) sends
  control changes only while MIDI ON/OFF is on; with it off, it still sends MIDI
  clock and start/stop, so the port looks alive but no control ever reports. The
  page notices this (MIDI connected, only clock arriving), says so above the panel
  and pulses the panel's MIDI button. The A9's MIDI channel is set under
  MY SETTINGS > MIDI (default 1).
* **Why not DJ Link.** A DJM-A9 sends no parameter packets to a computer posing as
  rekordbox lighting (tried on hardware), so DJ Link supplies only on-air and
  signal presence.
* **Models.** Maps for the DJM-A9, DJM-900NXS2 (both from rekordbox 7's
  `MidiMappings`), DJM-V10 (LX Studio + rekordbox) and Xone:96 (faders CC 0–3,
  cross-fader CC 4 on MIDI channel 16) are built in, chosen from the MIDI input's
  name or the mixer's DJ Link name, or picked by hand. Some DJM-A9 entries (the
  Sound Color FX buttons, headphones B, Beat FX ON) and the whole DJM-V10 map come
  from other sources and have not been checked on hardware; the Xone:96 only
  reports its faders and cross-fader over MIDI (as used by the classic Xone On-Air
  show). The activity log flags any message the map does not know.
* **How it is drawn.** The parts with depth (knobs, fader caps, rubber buttons,
  lit lenses, jacks, screws) are shaded per pixel in `gui/mixer_controls/sprites.rs`
  as height fields under one light from the upper left, about 33° up. Each casts a
  soft shadow on a powder-coated plate. Knobs sit in shallow wells with raised silk
  scale dots; fader slots are molded recesses with a brushed metal rail; meters and
  LEDs sit behind smoked windows; silk labels are printed with a slight emboss.
  Lit LEDs glow through their diffusers and spill light around them, and the Beat
  FX screen has an LCD pixel grid under glass. Each part is shaded once for the
  size it is drawn at, rounded up to a 3% step, and kept as a texture. When the
  window is resized, new sizes are shaded on background threads while the nearest
  existing size stands in.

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
| (new) media device settings: the 0x46/0x47 device-settings request and the WAVEFORM COLOR of `DEVSETTING.DAT` | `media_settings.rs`, `virtual_cdj.rs` (`media_waveform_style`), `archive.rs` | ✅ asks the media holding each deck's track, as players do, so decks are drawn in their own style; archives carry `DEVSETTING.DAT`. Unverified on hardware: whether a CDJ (not rekordbox) answers the request |
| `dbserver` (`Field`s, `Message`, `Client`, port discovery) | `dbserver.rs` | ✅ |
| `MetadataFinder`, `BeatGridFinder`, `WaveformFinder`, `ArtFinder`, `AnalysisTagFinder`, `SignatureFinder` | `metadata_finder.rs`, `data.rs` | ✅ merged into one finder producing `TrackData` |
| `TimeFinder` | `time_finder.rs` | ✅ |
| electro `Metronome`/`Snapshot` | `metronome.rs` | ✅ |
| `CueList`, `BeatGrid`, `WaveformPreview`/`Detail`, `TrackMetadata`, ANLZ song structure | `data.rs` | ✅ all three waveform styles, drawn the way rbxport draws them, which matches the players rather than Java's components: 3-Band bytes are low, mid, high (Java reads mid, high, low), each point colored by which bands reach it; RGB is one bar per column, height from byte 0 of `PWV4`, in the documented R, G, B order (Java swaps green and blue in the detail); Blue shades from blue to cream |
| `MenuLoader` (browsing player menus) | `menu_loader.rs` | ◐ the all-tracks list, playlist folders and playlists, and per-track metadata, used to find rekordbox Collection tracks on media and to browse media without NFS; other menus not ported |
| crate-digger `Database` (DeviceSQL `export.pdb`) | `pdb.rs` | ✅ tracks, artists, albums, genres, labels, keys, colors, artwork, playlist tree and entries, histories |
| crate-digger `RekordboxAnlz` (`.DAT`/`.EXT`/`.2EX` files) | `data.rs` | ✅ beat grids, cues, waveforms, song structure |
| crate-digger `Archivist` | `archive.rs` (`create_archive`) | ✅ |
| `OpusProvider` (metadata archives, PSSI matching, Device Library Plus SQLite) | `archive.rs` | ✅ (media-details broadcasts for archives not ported) |
| `VirtualRekordbox`, Opus modes of `VirtualCdj` and `CdjStatus` | `virtual_cdj.rs`, `packets.rs` | ✅ rekordbox lighting and Device Library Plus modes |
| XDJ-AZ support (on-air from beats, USB 2 slot, Beatport streaming slot, beat finder start) | `beat_finder.rs`, `packets.rs`, `lib.rs` | ✅ |
| `CrateDigger` NFS download of `export.pdb` from players | `nfs.rs` | ◐ downloads `export.pdb` for the Player Media page; track metadata still comes from dbservers (or archives for the Opus Quad) |

### Application (`crates/beat-link-trigger`)

| Clojure namespace | Rust | Status |
| --- | --- | --- |
| `BeatLinkTrigger`, `core` (startup, CLI) | `main.rs`, `app.rs` | ✅ |
| `triggers` (matching, enabled filters, activation, MIDI clock, Link, auto-reconnect) | `triggers.rs`, `rules.rs`, `features.rs`, `app.rs`, `gui/triggers.rs`, `gui/rule_editor.rs` | ✅ classic triggers load as rules; feature switches (`features.rs`) and a native When / Then editor |
| `expressions`, `expressions.triggers`, `expressions.show` | `expressions.rs` | ◐ Rhai replaces Clojure; most helpers ported |
| `editors` | `gui/editor.rs` (one tabbed editor window) | ✅ Rhai syntax highlighting, line numbers, compile check on apply, and a searchable reference that inserts at the cursor |
| `carabiner` + beat-carabiner | `carabiner.rs`, `gui/services.rs` | ◐ all sync modes; the "tempo-if-close" follow mode is not ported (jumps only) |
| `players` (Player Status) | `gui/decks.rs` | ✅ decks laid out like djay Pro: artwork, Camelot-colored key, tempo and pitch, time, beat in bar, overview and scrolling detail waveforms in rekordbox colors, phrases; Opus mode and XDJ-XZ/AZ slot labels included |
| (Java's cue and loop markers on waveform components) | `gui/cue_marks.rs` | ✅ drawn as rbxport draws them: hot cues as lettered badges in their color (uncolored ones take the CDJ table's green, hot loops orange), memory cues as down-pointing triangles in their color (red without one), loops (memory, hot, and the one the deck is playing, from CDJ-3000 status) as blue bands. They sit in a lane above the waveform, with loop bands behind it and loop bars under it, so the waveform's colors are never covered. The legacy (pre-nexus 2) dbserver cue list now reads the cue flag and hot cue number from bytes 1 and 2 as beat-link does; it used to drop every memory point and hot cue that was not a loop |
| Opus Quad archive management (`players` slot menus, `track-loader/create-metadata-archive`) | `gui/players.rs` Opus Quad Archives page, `main.rs` | ✅ plus Device Library Plus key entry |
| `show`, `show-cues`, `show-util` | `shows.rs`, `gui/shows.rs` | ◐ runtime and an editor for tracks and cues; cues sit on a beat ruler with draggable edges, not painted on the waveform |
| `show-phrases` (phrase triggers) | — | ✗ (song structure data is parsed and available) |
| `overlay` | `overlay.rs` | ✅ (custom fonts route not ported) |
| `playlist-writer` | `playlist.rs` | ✅ |
| (new) set recorder | `recorder/`, `gui/recorder.rs` | ✅ WAV, AIFF, FLAC and MP3, with a Markdown tracklist that names each track's source |
| (new) mixer view | `mixer/`, `gui/mixer.rs`, `gui/mixer/`, `gui/mixer_controls.rs` | new: DJM faders, EQ, trim and effects from the mixer's USB MIDI, on-air from DJ Link |
| `simulator` | `simulator.rs` | ✅ |
| `track-loader` | `gui/players.rs` Player Remote page, `gui/collection/` | ✅ by rekordbox ID, by picking from the rekordbox collection, or by browsing the media in the players |
| (new) rekordbox collection browser | `rekordbox/`, `gui/collection/` | new: reads rekordbox 6/7 `master.db`, see [rekordbox Collection](#rekordbox-collection-loading-tracks-from-your-collection) |
| (new) player media browser | `rekordbox/device.rs`, `gui/collection/devices.rs` | new: the libraries on the USB and SD in the players, see [Player Media](#player-media-browsing-the-usb-and-sd-in-the-players) |
| `settings-loader` | `gui/players.rs` Player Remote page | ✅ |
| `expression-report` | `report.rs` | ✅ (no in-page edit buttons) |
| `logs` | `logs.rs` | ✅ |
| `prefs`, `settings` | `config.rs`, `legacy.rs` | ✅ JSON, plus Java `.blt`/`.bls` import |
| `menus`, `about`, `help` | `gui/mod.rs`, `gui/dialogs.rs` | ◐ the embedded user guide is not bundled |
| `nrepl` | — | ✗ not applicable without Clojure |

## How this rewrite was verified

Unit and integration tests (`cargo test --workspace`: 80 unit tests, plus the two
Linux-only integration suites described below) cover interface selection, packet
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

The protocol layer was also tested on macOS against a DJM-A9, CDJ-3000Xs and
CDJ-2000NXS2s; see [above](#djm-a9-cdj-3000x-and-cdj-2000nxs2-tested-on-hardware).

Not verified here: other hardware (including the Opus Quad and XDJ-AZ), the full
application (triggers, shows, MIDI) on real hardware, real rekordbox export files
(the `export.pdb`, ANLZ and `exportLibrary.db` fixtures are generated by the tests
from the published format descriptions and the queries beat-link makes), real
MIDI devices, a real Carabiner/Ableton Link session, and Windows builds.
