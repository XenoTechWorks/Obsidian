//! Decodes real block sounds from an installation (OBSIDIAN_TEST_INSTALL).

use obsidian_assets::Installation;
use obsidian_assets::sound::SoundTable;

#[test]
fn block_sounds_decode() {
    let Ok(dir) = std::env::var("OBSIDIAN_TEST_INSTALL") else { return };
    let install = Installation::open(dir).expect("open installation");
    let table = SoundTable::from_stack(install.resource_stack(&[]).expect("stack")).expect("sound tables");
    for (block, event) in [("minecraft:stone", "break"), ("minecraft:oak_planks", "place"), ("minecraft:glass", "break"), ("minecraft:dirt", "break")] {
        let ev = table.block_event(block, event).unwrap_or_else(|| panic!("{block} {event}"));
        for v in &ev.variants {
            let clip = table.clip(v).unwrap_or_else(|| panic!("decode {v}"));
            let s = &clip.samples;
            let peak = s.iter().map(|x| i32::from(*x).abs()).max().unwrap_or(0);
            // Real recordings are mostly low-frequency: neighbouring samples
            // differ far less than the signal itself. Mis-decoded ADPCM is noise.
            let energy: f64 = s.iter().map(|&x| f64::from(x).powi(2)).sum();
            let diff: f64 = s.windows(2).map(|w| (f64::from(w[1]) - f64::from(w[0])).powi(2)).sum();
            let secs = s.len() as f64 / f64::from(clip.rate) / f64::from(clip.channels);
            println!("{v}: {} Hz x{}, {secs:.2} s, peak {peak}, diff/energy {:.3}", clip.rate, clip.channels, diff / energy.max(1.0));
            assert!(secs > 0.05 && secs < 5.0, "{v} length {secs}");
            assert!(peak > 1000, "{v} is near silent");
            // The stronger check: every ADPCM frame stores the previous
            // frame's last two samples, which a correct decoder reproduces.
            let raw = install.resource_stack(&[]).unwrap().read(&format!("{v}.fsb")).unwrap().unwrap();
            let base = raw.len() - (u32::from_le_bytes(raw[20..24].try_into().unwrap()) as usize);
            let (ok, total) = obsidian_assets::sound::fadpcm_consistency(&raw[base..], s.len());
            println!("  history check {ok}/{total}");
            assert_eq!(ok, total, "{v} decodes inconsistently");
        }
    }
}

