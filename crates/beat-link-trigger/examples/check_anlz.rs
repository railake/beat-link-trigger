fn main() {
    let key = beat_link_trigger::rekordbox::load_key();
    let path = beat_link_trigger::rekordbox::BrowserPrefs::load().database_path().unwrap();
    let lib = beat_link_trigger::rekordbox::load_library(&path, key.as_deref()).unwrap();
    let t = lib.tracks.iter().find(|t| t.title.contains("Anti-Brake")).unwrap();
    let actual = std::fs::metadata(&t.location).map(|m| m.len()).unwrap_or(0);
    println!("db file_size={} actual={} path={}", t.file_size, actual, t.location);
    println!("match={}", t.file_size == actual);
}
