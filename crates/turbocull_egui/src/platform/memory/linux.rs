use std::io;
use std::path::{Component, Path, PathBuf};

#[cfg(target_os = "linux")]
pub(super) fn available() -> Option<u64> {
    let read = |path: &Path| std::fs::read_to_string(path);
    available_with(&read)
}

fn available_with(read: &impl Fn(&Path) -> io::Result<String>) -> Option<u64> {
    let meminfo = read(Path::new("/proc/meminfo")).ok()?;
    let mut available = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))?
        .split_whitespace();
    let kib = available.next()?.parse::<u64>().ok()?;
    if available.next()? != "kB" {
        return None;
    }
    let host = kib.checked_mul(1024)?;
    let membership = read(Path::new("/proc/self/cgroup")).ok()?;
    let mut unified = None;
    let mut legacy = None;
    for line in membership.lines() {
        let mut fields = line.splitn(3, ':');
        let id = fields.next()?.parse::<u32>().ok()?;
        let controllers = fields.next()?;
        let path = fields.next()?;
        if id == 0 && controllers.is_empty() {
            unified = Some((Version::V2, path));
        } else if controllers
            .split(',')
            .any(|controller| controller == "memory")
        {
            legacy = Some((Version::V1, path));
        }
    }
    let Some((version, group)) = legacy.or(unified) else {
        return Some(host);
    };
    let group = absolute_path(group)?;
    let mounts = read(Path::new("/proc/self/mountinfo")).ok()?;
    let (root, mount) = mounts
        .lines()
        .filter_map(|line| version.mount(line))
        .filter(|(root, _)| group.starts_with(root))
        .min_by_key(|(root, _)| root.components().count())?;
    let relative = group.strip_prefix(&root).ok()?;
    let leaf = mount.join(relative);
    let (limit, usage) = match version {
        Version::V1 => ("memory.limit_in_bytes", "memory.usage_in_bytes"),
        Version::V2 => ("memory.max", "memory.current"),
    };
    let mut available = host;
    for directory in leaf.ancestors().take_while(|path| path.starts_with(&mount)) {
        let max = match read(&directory.join(limit)) {
            Ok(value) => value,
            // v2 omits these files at the hierarchy root, and in groups without the
            // memory controller. Confirm the group still exists before walking up.
            Err(error) if version == Version::V2 && error.kind() == io::ErrorKind::NotFound => {
                if !matches!(
                    read(&directory.join(usage)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound
                ) {
                    return None;
                }
                read(&directory.join("cgroup.controllers")).ok()?;
                continue;
            }
            Err(_) => return None,
        };
        let max = max.trim();
        if version == Version::V2 && max == "max" {
            continue;
        }
        let max = max.parse::<u64>().ok()?;
        // v1's unlimited value is LONG_MAX rounded down to a page (64-bit Linux).
        if version == Version::V1 && max >= (i64::MAX as u64) - 65_535 {
            continue;
        }
        let current = read(&directory.join(usage)).ok()?.trim().parse().ok()?;
        available = available.min(max.saturating_sub(current));
    }
    Some(available)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    V1,
    V2,
}

impl Version {
    fn mount(self, line: &str) -> Option<(PathBuf, PathBuf)> {
        let (location, fs) = line.split_once(" - ")?;
        let mut fs = fs.split_whitespace();
        let kind = fs.next()?;
        fs.next()?; // source
        let options = fs.next()?;
        if !(self == Self::V2 && kind == "cgroup2"
            || self == Self::V1 && kind == "cgroup" && options.split(',').any(|o| o == "memory"))
        {
            return None;
        }
        let mut location = location.split_whitespace().skip(3);
        Some((mount_path(location.next()?)?, mount_path(location.next()?)?))
    }
}

fn absolute_path(path: &str) -> Option<&Path> {
    let path = Path::new(path);
    (path.is_absolute() && !path.components().any(|part| part == Component::ParentDir))
        .then_some(path)
}

fn mount_path(field: &str) -> Option<PathBuf> {
    let mut escapes = field.split('\\');
    let mut path = String::from(escapes.next()?);
    for escape in escapes {
        let (code, rest) = escape.split_at_checked(3)?;
        path.push(match code {
            "040" => ' ',
            "011" => '\t',
            "012" => '\n',
            "134" => '\\',
            _ => return None,
        });
        path.push_str(rest);
    }
    Some(absolute_path(&path)?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(membership: &str, mounts: &str, files: &[(&str, &str)]) -> Option<u64> {
        available_with(&|path| {
            let value = match path.to_str().unwrap() {
                "/proc/meminfo" => Some("MemAvailable: 100 kB\n"),
                "/proc/self/cgroup" => Some(membership),
                "/proc/self/mountinfo" => Some(mounts),
                name => files.iter().find(|(file, _)| *file == name).map(|p| p.1),
            };
            value
                .map(str::to_owned)
                .ok_or(io::ErrorKind::NotFound.into())
        })
    }

    const V2: &str = "32 25 0:28 / /cg rw - cgroup2 none rw";

    #[test]
    fn no_memory_hierarchy_or_an_unlimited_hierarchy_preserves_the_host_estimate() {
        assert_eq!(probe("2:cpu:/batch\n", "", &[]), Some(102_400));
        assert_eq!(
            probe(
                "0::/job\n",
                V2,
                &[
                    ("/cg/cgroup.controllers", "memory"),
                    ("/cg/job/memory.max", "max")
                ],
            ),
            Some(102_400)
        );
    }

    #[test]
    fn parent_usage_includes_siblings_and_the_tightest_visible_limit_wins() {
        let probe_usage = |usage| {
            probe(
                "0::/batch/job\n",
                V2,
                &[
                    ("/cg/cgroup.controllers", "memory"),
                    ("/cg/batch/memory.max", "200000"),
                    ("/cg/batch/memory.current", usage),
                    ("/cg/batch/job/memory.max", "140000"),
                    ("/cg/batch/job/memory.current", "10000"),
                ],
            )
        };
        assert_eq!(probe_usage("50000"), Some(102_400));
        assert_eq!(probe_usage("180000"), Some(20_000));
        assert_eq!(probe_usage("210000"), Some(0));
    }

    #[test]
    fn legacy_memory_wins_in_hybrid_mode_and_mount_roots_are_relative() {
        assert_eq!(
            probe(
                "0::/batch/job\n3:memory:/batch/job\n",
                "32 25 0:28 /batch /memory\\040test rw - cgroup none rw,memory",
                &[
                    ("/memory test/memory.limit_in_bytes", "9223372036854771712"),
                    ("/memory test/job/memory.limit_in_bytes", "48000"),
                    ("/memory test/job/memory.usage_in_bytes", "16000"),
                ],
            ),
            Some(32_000)
        );
    }

    #[test]
    fn unreadable_or_invalid_limits_do_not_silently_report_host_ram() {
        assert_eq!(probe("0::/job\n", "", &[]), None);
        assert_eq!(probe("0::/job\n", V2, &[]), None);
        for max in ["broken", "1024"] {
            assert_eq!(probe("0::/job\n", V2, &[("/cg/job/memory.max", max)]), None);
        }
        assert_eq!(probe("0::/../job\n", V2, &[]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "native probe: run with readable procfs and cgroup mounts"]
    fn native_probe_reports_available_bytes() {
        let bytes = available().expect("native probe failed");
        eprintln!("available memory: {bytes} bytes");
    }
}
