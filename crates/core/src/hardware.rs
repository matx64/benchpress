//! Normalization helpers used to group results.

use crate::result::Memory;

const MARKETED_GB: &[u32] = &[
    2, 4, 6, 8, 12, 16, 18, 24, 32, 36, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024,
];

/// Marketed RAM size in GB for a reported total, e.g. 15.4 GiB → 16.
pub fn memory_bucket(total_bytes: u64) -> u32 {
    let gib = total_bytes as f64 / f64::from(1u32 << 30);
    MARKETED_GB
        .iter()
        .copied()
        .find(|&s| gib <= f64::from(s) * 1.01)
        .unwrap_or_else(|| ((gib / 256.0).ceil() as u32) * 256)
}

/// Memory as `32 GB · DDR4-3200 · 1 of 2 slots`, with the parts the probe could read.
pub fn memory_label(m: &Memory) -> String {
    let mut parts = vec![format!(
        "{} GB{}",
        memory_bucket(m.total_bytes),
        if m.unified { " unified" } else { "" }
    )];
    match (&m.kind, m.speed_mts) {
        (Some(k), Some(s)) => parts.push(format!("{k}-{s}")),
        (Some(k), None) => parts.push(k.clone()),
        (None, Some(s)) => parts.push(format!("{s} MT/s")),
        (None, None) => {}
    }
    match (m.modules, m.slots, m.form.as_deref()) {
        (Some(n), Some(s), _) if n >= 1 && n <= s && s <= 64 => {
            parts.push(format!("{n} of {s} slots"));
        }
        (_, _, Some("soldered")) if !m.unified => parts.push("soldered".into()),
        _ => {}
    }
    parts.join(" · ")
}

/// Whether one module sits in a board with more slots, which leaves the memory running on one channel.
pub fn single_module(m: &Memory) -> bool {
    m.modules == Some(1) && m.slots.is_some_and(|s| (2..=64).contains(&s))
}

/// Total L3 cache as `96 MB L3`, or `512 KB L3` below a megabyte.
pub fn cache_label(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        let mb = bytes as f64 / f64::from(1u32 << 20);
        if mb.fract() == 0.0 {
            format!("{mb:.0} MB L3")
        } else {
            format!("{mb:.1} MB L3")
        }
    } else {
        format!("{} KB L3", bytes >> 10)
    }
}

/// Short vendor name, e.g. `Micro-Star International Co., Ltd.` → `MSI`.
pub fn tidy_vendor(v: &str) -> String {
    let l = v.to_ascii_lowercase();
    let known = [
        ("lenovo", "Lenovo"),
        ("dell", "Dell"),
        ("asustek", "ASUS"),
        ("micro-star", "MSI"),
        ("hewlett-packard", "HP"),
        ("gigabyte", "Gigabyte"),
        ("asrock", "ASRock"),
        ("biostar", "Biostar"),
    ];
    known
        .iter()
        .find(|(k, _)| l.starts_with(k))
        .map_or_else(|| v.trim().to_owned(), |(_, n)| (*n).to_owned())
}

/// The machine name worth showing next to a CPU. A self-built desktop reports its motherboard
/// (`MS-7D48`, `B650M AORUS ELITE`), which says nothing about the machine, so it gets none.
pub fn machine_name(
    vendor: Option<&str>,
    family: Option<&str>,
    form_factor: Option<&str>,
) -> Option<String> {
    let family = family?;
    let board_maker = vendor.is_some_and(|v| {
        matches!(
            tidy_vendor(v).as_str(),
            "MSI" | "ASUS" | "Gigabyte" | "ASRock" | "Biostar"
        )
    });
    (!(board_maker && form_factor == Some("desktop"))).then(|| family.to_owned())
}

/// Normalized CPU family from a brand string, e.g.
/// `Intel(R) Core(TM) i7-1185G7 @ 3.00GHz` → `Intel Core i7-1185G7`.
pub fn cpu_family(brand: &str) -> String {
    let mut s = brand.to_owned();
    for noise in ["(R)", "(r)", "(TM)", "(tm)", "®", "™"] {
        s = s.replace(noise, " ");
    }
    if let Some(i) = s.find('@') {
        s.truncate(i);
    }
    let mut words: Vec<&str> = s.split_whitespace().collect();
    if let Some(i) = words.iter().position(|w| matches!(*w, "w/" | "with")) {
        words.truncate(i);
    }
    if words.len() >= 2 && words[1] == "Gen" && words[0].ends_with("th") {
        words.drain(..2);
    }
    while let Some(last) = words.last() {
        let l = last.to_ascii_lowercase();
        let is_core_count =
            l.ends_with("-core") && l[..l.len() - 5].chars().all(|c| c.is_ascii_digit());
        if l == "processor" || l == "cpu" || is_core_count {
            words.pop();
        } else {
            break;
        }
    }
    words.retain(|w| *w != "CPU");
    if words.is_empty() {
        brand.trim().to_owned()
    } else {
        words.join(" ")
    }
}

/// Vendor guessed from a brand string, when it names one.
pub fn cpu_vendor(brand: &str) -> Option<&'static str> {
    let b = brand.to_ascii_lowercase();
    if b.starts_with("apple") {
        Some("Apple")
    } else if b.contains("amd") {
        Some("AMD")
    } else if b.contains("intel") {
        Some("Intel")
    } else if b.contains("ampere") {
        Some("Ampere")
    } else if b.contains("qualcomm") || b.contains("snapdragon") {
        Some("Qualcomm")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_family_normalizes_real_brand_strings() {
        let cases = [
            ("Apple M3 Pro", "Apple M3 Pro"),
            ("Apple M4", "Apple M4"),
            (
                "AMD Ryzen 7 7840U w/ Radeon 780M Graphics",
                "AMD Ryzen 7 7840U",
            ),
            ("AMD Ryzen 9 7950X 16-Core Processor", "AMD Ryzen 9 7950X"),
            (
                "AMD Ryzen 7 PRO 7840U with Radeon Graphics",
                "AMD Ryzen 7 PRO 7840U",
            ),
            ("AMD EPYC 7763 64-Core Processor", "AMD EPYC 7763"),
            (
                "Intel(R) Core(TM) i7-1185G7 @ 3.00GHz",
                "Intel Core i7-1185G7",
            ),
            (
                "11th Gen Intel(R) Core(TM) i7-1165G7 @ 2.80GHz",
                "Intel Core i7-1165G7",
            ),
            (
                "13th Gen Intel(R) Core(TM) i9-13900K",
                "Intel Core i9-13900K",
            ),
            ("Intel(R) Core(TM) Ultra 7 155H", "Intel Core Ultra 7 155H"),
            (
                "Intel(R) Xeon(R) CPU E5-2680 v4 @ 2.40GHz",
                "Intel Xeon E5-2680 v4",
            ),
            ("  Neoverse-N1  ", "Neoverse-N1"),
        ];
        for (brand, family) in cases {
            assert_eq!(cpu_family(brand), family, "{brand}");
        }
    }

    #[test]
    fn memory_bucket_rounds_to_marketed_sizes() {
        let gib = |g: f64| (g * f64::from(1u32 << 30)) as u64;
        let cases = [
            (7.6, 8),
            (15.4, 16),
            (16.0, 16),
            (18.0, 18),
            (23.4, 24),
            (30.5, 32),
            (36.0, 36),
            (62.7, 64),
            (125.0, 128),
            (1500.0, 1536),
        ];
        for (g, bucket) in cases {
            assert_eq!(memory_bucket(gib(g)), bucket, "{g} GiB");
        }
    }
}
