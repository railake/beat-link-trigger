use beat_link::link_export::catalog::CatalogTrack;
use std::path::PathBuf;

// Re-use Analysis through a small public path - it's private. Parse via data::AnlzSection.
use beat_link::data::AnlzSection;

fn main() {
    let dat = PathBuf::from(
        "/Users/vr-user/Library/Pioneer/rekordbox/share/PIONEER/USBANLZ/34a/7a4b6-125a-4f7b-b9cb-1aa01c7d007b/ANLZ0000.DAT",
    );
    let bytes = std::fs::read(&dat).expect("read");
    let sections = AnlzSection::parse_file(&bytes);
    println!("DAT sections: {}", sections.len());
    for s in &sections {
        println!("  {} header={} body={}", s.fourcc, s.len_header, s.body.len());
    }
    let pqtz = AnlzSection::find(&sections, "PQTZ");
    println!("PQTZ present: {}", pqtz.is_some());
    if let Some(s) = pqtz {
        let payload_start = (s.len_header as usize).saturating_sub(12);
        let beats = s.body.get(payload_start..).unwrap_or(&[]);
        println!("beat bytes {} -> {} beats", beats.len(), beats.len() / 8);
    }
}
