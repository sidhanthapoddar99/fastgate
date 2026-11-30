use super::{field, invalid};
use rustix::thread::CpuSet;
use sha2::Sha256;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    io::Read,
};

const MAX_CPUINFO: u64 = 4 * 1024 * 1024;

pub(super) fn bind(digest: &mut Sha256, affinity: &CpuSet) -> io::Result<()> {
    let mut text = String::new();
    File::open("/proc/cpuinfo")?
        .take(MAX_CPUINFO + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_CPUINFO {
        return Err(invalid("the CPU feature inventory exceeded its limit"));
    }
    let features = inventory(&text)?;
    let classes = (0..CpuSet::MAX_CPU)
        .filter(|&cpu| affinity.is_set(cpu))
        .map(|cpu| {
            features
                .get(&cpu)
                .ok_or_else(|| invalid("an allowed CPU has no kernel feature inventory"))
        })
        .collect::<io::Result<BTreeSet<_>>>()?;
    field(digest, &(classes.len() as u64).to_le_bytes());
    for facts in classes {
        field(digest, &(facts.len() as u64).to_le_bytes());
        for (name, values) in facts {
            field(digest, name.as_bytes());
            field(digest, &(values.len() as u64).to_le_bytes());
            values
                .iter()
                .for_each(|value| field(digest, value.as_bytes()));
        }
    }
    Ok(())
}

type CpuFacts<'a> = BTreeMap<&'a str, Vec<&'a str>>;

fn inventory(text: &str) -> io::Result<BTreeMap<usize, CpuFacts<'_>>> {
    let mut result = BTreeMap::new();
    for entry in text.split("\n\n") {
        let fields: BTreeMap<_, _> = entry
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim(), value.trim()))
            .collect();
        let Some(processor) = fields.get("processor") else {
            continue;
        };
        let cpu = processor
            .parse::<usize>()
            .map_err(|_| invalid("an allowed CPU index was invalid"))?;
        let facts = architecture_fields(&fields)?;
        if result.insert(cpu, facts).is_some() {
            return Err(invalid(
                "the kernel repeated a CPU in its feature inventory",
            ));
        }
    }
    Ok(result)
}

fn architecture_fields<'a>(fields: &BTreeMap<&'a str, &'a str>) -> io::Result<CpuFacts<'a>> {
    const KNOWN: &[&str] = &[
        "flags",
        "Features",
        "vendor_id",
        "cpu family",
        "model",
        "stepping",
        "microcode",
        "CPU implementer",
        "CPU architecture",
        "CPU variant",
        "CPU part",
        "CPU revision",
    ];
    if !["flags", "Features"]
        .iter()
        .any(|key| fields.get(key).is_some_and(|v| !v.is_empty()))
    {
        return Err(invalid("the kernel did not report the CPU features"));
    }
    Ok(fields
        .iter()
        .filter(|(name, _)| KNOWN.contains(name))
        .map(|(&name, value)| {
            let mut values: Vec<_> = value.split_ascii_whitespace().collect();
            values.sort_unstable();
            (name, values)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_changes_change_the_inventory_and_dynamic_frequency_does_not() {
        let first = inventory("processor: 0\nflags: sse2 avx\ncpu MHz: 900").unwrap();
        let same = inventory("processor: 0\nflags: avx sse2\ncpu MHz: 1200").unwrap();
        let changed = inventory("processor: 0\nflags: avx2 sse2").unwrap();
        assert_eq!(first, same);
        assert_ne!(first, changed);
        assert!(inventory("processor: 0\ncpu MHz: 1200").is_err());
    }
}
