fn main() {
    println!("=== HID (Pioneer/AlphaTheta) ===");
    match beat_link_trigger::dvs::list_devices() {
        Ok(devs) => {
            if devs.is_empty() {
                println!("(none)");
            }
            for d in devs {
                println!(
                    "{:04x}:{:04x} {} / {}  path={}",
                    d.vendor_id, d.product_id, d.manufacturer, d.product, d.path
                );
            }
        }
        Err(e) => println!("list_devices error: {e}"),
    }

    println!("\n=== cpal hosts/devices ===");
    let host = cpal::default_host();
    use cpal::traits::HostTrait;
    println!("default host: {:?}", host.id());
    if let Some(d) = host.default_output_device() {
        println!("default output: {}", label(&d));
    }
    if let Some(d) = host.default_input_device() {
        println!("default input: {}", label(&d));
    }
    println!("outputs:");
    if let Ok(devs) = host.output_devices() {
        for d in devs {
            println!("  - {}", label(&d));
        }
    }
    println!("inputs:");
    if let Ok(devs) = host.input_devices() {
        for d in devs {
            println!("  - {}", label(&d));
        }
    }

    println!("\n=== Engine live start/seek/play ===");
    let engine = beat_link_trigger::dvs::Engine::new();
    match engine.start() {
        Ok(()) => {
            println!("audio output started");
            let pcm = beat_link_trigger::dvs::Pcm::tone(48_000, 3_000, 440.0);
            engine.load(1, pcm);
            engine.seek_ms(1, 500);
            engine.set_playing(1, true);
            std::thread::sleep(std::time::Duration::from_millis(800));
            let snap = engine.snapshot(1);
            println!(
                "after ~800ms play: pos={}ms playing={} len={}ms",
                snap.position_ms, snap.playing, snap.length_ms
            );
            engine.seek_ms(1, 2000);
            let snap = engine.snapshot(1);
            println!("after seek 2000: pos={}ms", snap.position_ms);
            engine.set_playing(1, false);
            engine.stop();
            println!("ok");
        }
        Err(e) => println!("engine.start failed: {e}"),
    }
}

fn label(device: &cpal::Device) -> String {
    use cpal::traits::DeviceTrait;
    device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "?".into())
}
