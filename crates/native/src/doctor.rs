use crate::{Result, runtime};
use gtk::glib;
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const COMPONENTS: &[&str] = &[
    "niri",
    "xwayland-satellite",
    "Xwayland",
    "waybar",
    "hype-status",
    "hype-notch",
    "awww-daemon",
    "mako",
    "hypridle",
    "hype-control",
    "nm-applet",
    "blueman-applet",
    "warp-taskbar",
];
const NIRI_SERVICE: &[&str] = &["niri", "xwayland-satellite", "Xwayland"];

pub fn run() -> Result<()> {
    let uid = runtime::uid();
    let me = std::process::id();
    let mut clients = HashSet::new();
    let mut units: Vec<String> = Vec::new();
    let mut niri_service = None;
    println!("Processes (MiB; GPU-SHR is also counted under the other client)");
    println!(
        "{:>7} {:<15} {:>8} {:>8} {:>8} {:>7} {:>8} {:>8}  UNIT",
        "PID", "NAME", "PSS", "DIRTY", "SWAP", "THREADS", "GPU", "GPU-SHR"
    );
    for pid in fs::read_dir("/proc")?
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
    {
        let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
            continue;
        };
        let name = value(&status, "Name").unwrap_or_default();
        let owner = value(&status, "Uid")
            .and_then(|ids| ids.split_whitespace().nth(1)?.parse::<u32>().ok());
        if pid == me || owner != Some(uid) || !named(name, COMPONENTS) {
            continue;
        }
        let rollup = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap_or_default();
        let smaps = |key| value(&rollup, key).map_or(0, bytes);
        let (resident, shared) = drm_clients(
            fs::read_dir(format!("/proc/{pid}/fdinfo"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| fs::read_to_string(entry.path()).ok()),
            &mut clients,
        );
        let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup"))
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("0::"))
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        println!(
            "{pid:>7} {name:<15} {:>8} {:>8} {:>8} {:>7} {:>8} {:>8}  {}",
            mib(smaps("Pss")),
            mib(smaps("Private_Dirty")),
            mib(smaps("Swap")),
            value(&status, "Threads").unwrap_or("-"),
            mib(resident),
            mib(shared),
            unit(&cgroup)
        );
        if name == "niri" && niri_service.is_none() && cgroup.ends_with("/niri.service") {
            niri_service = Some(cgroup.clone());
        }
        if !units.contains(&cgroup) {
            units.push(cgroup);
        }
    }

    println!("\nUnits (MiB)");
    println!("{:>8} {:>8} {:>8}  UNIT", "MEMORY", "SWAP", "SHMEM");
    for cgroup in &units {
        let read = |file: &str| fs::read_to_string(cgroup_dir(cgroup).join(file)).ok();
        let total = |file: &str| read(file).map_or("-".to_owned(), |text| mib(bytes(&text)));
        let shmem = read("memory.stat")
            .and_then(|stat| value(&stat, "shmem").map(bytes))
            .map_or("-".to_owned(), mib);
        println!(
            "{:>8} {:>8} {shmem:>8}  {}",
            total("memory.current"),
            total("memory.swap.current"),
            unit(cgroup)
        );
    }

    let mut roots = vec![
        glib::home_dir().join(".icons"),
        glib::user_data_dir().join("icons"),
    ];
    roots.extend(glib::system_data_dirs().iter().map(|dir| dir.join("icons")));
    let caches = unreadable_icon_caches(&roots);
    if !caches.is_empty() {
        let (paths, fix) = chmod_hint(&caches);
        println!(
            "\nWarning: GTK apps cannot read {paths}, so each one scans every icon and keeps about 40 MiB more. Fix: {fix}"
        );
    }

    let Some(cgroup) = niri_service else {
        println!("\nniri does not run as niri.service; skipped the stray process check");
        return Ok(());
    };
    let members: Vec<(u32, String)> = fs::read_to_string(cgroup_dir(&cgroup).join("cgroup.procs"))?
        .lines()
        .filter_map(|pid| {
            let pid = pid.parse().ok()?;
            let name = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
            Some((pid, name.trim_end().to_owned()))
        })
        .collect();
    println!("\nniri.service holds {} processes", members.len());
    let strays = strays(&members);
    if !strays.is_empty() {
        println!(
            "Warning: niri.service also holds {}. Start them in their own scope: a memory kill of niri.service ends the session.",
            strays.join(", ")
        );
    }
    Ok(())
}

fn unreadable_icon_caches(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .flat_map(|root| fs::read_dir(root).into_iter().flatten().flatten())
        .map(|theme| theme.path().join("icon-theme.cache"))
        .filter(|cache| cache.is_file() && fs::File::open(cache).is_err())
        .collect()
}

fn chmod_hint(caches: &[PathBuf]) -> (String, String) {
    let paths = caches
        .iter()
        .map(|cache| format!("'{}'", cache.display().to_string().replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(" ");
    let sudo = if caches
        .iter()
        .all(|cache| fs::metadata(cache).is_ok_and(|m| m.uid() == runtime::uid()))
    {
        ""
    } else {
        "sudo "
    };
    let fix = format!("{sudo}chmod 0644 {paths}");
    (paths, fix)
}

fn strays(members: &[(u32, String)]) -> Vec<String> {
    members
        .iter()
        .filter(|(_, name)| !named(name, NIRI_SERVICE))
        .map(|(pid, name)| format!("{pid} {name}"))
        .collect()
}

fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix([':', ' ']))
        .map(str::trim)
}

fn bytes(value: &str) -> u64 {
    let mut parts = value.split_whitespace();
    let number = parts
        .next()
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    number
        * match parts.next() {
            Some("kB" | "KiB") => 1 << 10,
            Some("MiB") => 1 << 20,
            Some("GiB") => 1 << 30,
            _ => 1,
        }
}

fn mib(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / f64::from(1 << 20))
}

fn named(comm: &str, names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| name.get(..15).unwrap_or(name) == comm)
}

fn unit(cgroup: &str) -> &str {
    cgroup.rsplit('/').next().unwrap_or_default()
}

fn cgroup_dir(cgroup: &str) -> std::path::PathBuf {
    Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/'))
}

fn drm_clients(
    fdinfos: impl IntoIterator<Item = String>,
    seen: &mut HashSet<(String, String)>,
) -> (u64, u64) {
    let mut total = (0, 0);
    for fdinfo in fdinfos {
        let Some(id) = value(&fdinfo, "drm-client-id") else {
            continue;
        };
        let device = value(&fdinfo, "drm-pdev").unwrap_or_default();
        if !seen.insert((device.to_owned(), id.to_owned())) {
            continue;
        }
        let sum = |prefix: &str| -> u64 {
            fdinfo
                .lines()
                .filter_map(|line| Some(bytes(line.strip_prefix(prefix)?.split_once(':')?.1)))
                .sum()
        };
        total.0 += sum("drm-resident-");
        total.1 += sum("drm-shared-");
    }
    total
}

#[cfg(test)]
mod tests {
    use super::{
        COMPONENTS, NIRI_SERVICE, bytes, chmod_hint, drm_clients, named, strays,
        unreadable_icon_caches, value,
    };
    use std::{collections::HashSet, fs, os::unix::fs::PermissionsExt};

    #[test]
    fn values_match_whole_keys_only() {
        let rollup = "Rss:  58212 kB\nSwapPss:  3 kB\nSwap:  12 kB\n";
        assert_eq!(value(rollup, "Swap"), Some("12 kB"));
        assert_eq!(value("shmem_thp 0\nshmem 4096\n", "shmem"), Some("4096"));
        assert_eq!(value(rollup, "Pss"), None);
        assert_eq!(bytes("12 kB"), 12 << 10);
        assert_eq!(bytes("341 MiB"), 341 << 20);
        assert_eq!(bytes("4096\n"), 4096);
        assert_eq!(bytes(""), 0);
    }

    #[test]
    fn truncated_process_names_still_match() {
        assert!(named("xwayland-satell", NIRI_SERVICE));
        assert!(named("Xwayland", NIRI_SERVICE));
        assert!(!named("waybar", NIRI_SERVICE));
        assert!(named("blueman-applet", COMPONENTS));
        assert!(!named("hype", COMPONENTS));
    }

    #[test]
    fn only_unreadable_icon_caches_are_reported() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let icons = tempfile::tempdir().unwrap();
        for (theme, mode) in [("Readable", 0o644), ("Hidden", 0o000)] {
            let cache = icons.path().join(theme).join("icon-theme.cache");
            fs::create_dir(icons.path().join(theme)).unwrap();
            fs::write(&cache, "cache").unwrap();
            fs::set_permissions(&cache, fs::Permissions::from_mode(mode)).unwrap();
        }
        fs::create_dir(icons.path().join("Uncached")).unwrap();
        let hidden = icons.path().join("Hidden/icon-theme.cache");
        assert_eq!(
            unreadable_icon_caches(&[icons.path().into(), icons.path().join("missing")]),
            [hidden]
        );
    }

    #[test]
    fn icon_cache_fix_quotes_paths_and_uses_sudo_only_for_foreign_files() {
        let icons = tempfile::tempdir().unwrap();
        let own = icons.path().join("it's mine");
        fs::write(&own, "cache").unwrap();
        let quoted = format!("'{}/it'\\''s mine'", icons.path().display());
        assert_eq!(
            chmod_hint(std::slice::from_ref(&own)),
            (quoted.clone(), format!("chmod 0644 {quoted}"))
        );
        let foreign = icons.path().join("missing");
        assert_eq!(
            chmod_hint(&[own, foreign]).1,
            format!(
                "sudo chmod 0644 {quoted} '{}/missing'",
                icons.path().display()
            )
        );
    }

    #[test]
    fn only_non_compositor_members_of_niri_service_are_strays() {
        let members = [
            (1, "niri"),
            (2, "xwayland-satell"),
            (3, "Xwayland"),
            (4, "waybar"),
        ]
        .map(|(pid, name)| (pid, name.to_owned()));
        assert_eq!(strays(&members), ["4 waybar"]);
        assert!(strays(&members[..3]).is_empty());
    }

    #[test]
    fn drm_clients_count_once_per_device_and_client() {
        let client = |device: &str, id: u32| {
            format!(
                "pos:\t0\ndrm-driver:\ti915\ndrm-client-id:\t{id}\ndrm-pdev:\t{device}\n\
                 drm-total-system0:\t734880 KiB\ndrm-shared-system0:\t1 MiB\n\
                 drm-resident-system0:\t2 MiB\ndrm-resident-stolen-local0:\t4 KiB\n"
            )
        };
        let mut seen = HashSet::new();
        let resident = (2 << 20) + (4 << 10);
        let fds = [
            client("0000:00:02.0", 3),
            client("0000:00:02.0", 3),
            "pos:\t0\n".into(),
        ];
        assert_eq!(drm_clients(fds, &mut seen), (resident, 1 << 20));
        assert_eq!(drm_clients([client("0000:00:02.0", 3)], &mut seen), (0, 0));
        assert_eq!(
            drm_clients([client("0000:03:00.0", 3)], &mut seen),
            (resident, 1 << 20)
        );
    }
}
