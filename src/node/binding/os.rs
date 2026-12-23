//! `internalBinding('os')` and `internalBinding('credentials')`.

use rquickjs::{function::Opt, Array, Ctx, Object, Result, Value};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, Networks, RefreshKind, System};

use super::functions;
use crate::{
    js::object,
    node::{bytes, encoding::Encoding, errno},
};

/// Read a figure about the memory in bytes. Node.js also reports 0 when the system has none.
fn memory(read: impl FnOnce(&System) -> u64) -> f64 {
    let memory = MemoryRefreshKind::nothing().with_ram();
    System::new_with_specifics(RefreshKind::nothing().with_memory(memory)).map_or(0.0, |system| read(&system) as f64)
}

/// The user, nice, system, idle and interrupt times of each processor in milliseconds.
fn cpu_times() -> Vec<[f64; 5]> {
    // Only Linux publishes these without platform-specific calls.
    let Ok(stat) = std::fs::read_to_string("/proc/stat") else { return Vec::new() };
    let times = |line: &str| {
        let mut fields = line.strip_prefix("cpu")?.split_whitespace();
        fields.next()?.parse::<u32>().ok()?;
        let fields: Vec<f64> = fields.map_while(|field| field.parse::<f64>().ok()).map(|ticks| ticks * 10.0).collect();
        Some([*fields.first()?, *fields.get(1)?, *fields.get(2)?, *fields.get(3)?, *fields.get(5)?])
    };
    stat.lines().filter(|line| !line.starts_with("cpu ")).map_while(times).collect()
}

fn cpus(ctx: Ctx<'_>) -> Result<Array<'_>> {
    let output = Array::new(ctx)?;
    let frequency = CpuRefreshKind::nothing().with_frequency();
    let Ok(system) = System::new_with_specifics(RefreshKind::nothing().with_cpu(frequency)) else { return Ok(output) };
    let times = cpu_times();
    for (index, cpu) in system.cpus().iter().enumerate() {
        output.set(output.len(), cpu.brand().trim())?;
        output.set(output.len(), cpu.frequency() as f64)?;
        for time in times.get(index).copied().unwrap_or_default() {
            output.set(output.len(), time)?;
        }
    }
    Ok(output)
}

fn interfaces<'js>(ctx: Ctx<'js>, _error: Value<'js>) -> Result<Array<'js>> {
    let output = Array::new(ctx)?;
    let Ok(networks) = Networks::new_with_refreshed_list() else { return Ok(output) };
    let mut networks: Vec<_> = networks.iter().collect();
    networks.sort_by_key(|(name, _)| *name);
    for (name, network) in networks {
        for address in network.ip_networks() {
            let (mask, family) = match address.addr {
                std::net::IpAddr::V4(_) => {
                    let bits = u32::MAX.checked_shl(32 - u32::from(address.prefix)).unwrap_or(0);
                    (std::net::Ipv4Addr::from_bits(bits).to_string(), "IPv4")
                }
                std::net::IpAddr::V6(_) => {
                    let bits = u128::MAX.checked_shl(128 - u32::from(address.prefix)).unwrap_or(0);
                    (std::net::Ipv6Addr::from_bits(bits).to_string(), "IPv6")
                }
            };
            let start = output.len();
            output.set(start, name.to_string_lossy().into_owned())?;
            output.set(start + 1, address.addr.to_string())?;
            output.set(start + 2, mask)?;
            output.set(start + 3, family)?;
            output.set(start + 4, network.mac_address().to_string())?;
            output.set(start + 5, address.addr.is_loopback())?;
            output.set(start + 6, if family == "IPv6" { 0 } else { -1 })?;
        }
    }
    Ok(output)
}

/// The system name, version, release and machine.
fn information() -> [String; 4] {
    #[cfg(unix)]
    {
        // SAFETY: zeros are valid in a plain structure of C strings.
        let mut names: libc::utsname = unsafe { std::mem::zeroed() };
        // SAFETY: the call only writes to the structure.
        if unsafe { libc::uname(&mut names) } >= 0 {
            let text = |field: &[libc::c_char]| {
                field
                    .iter()
                    .take_while(|&&unit| unit != 0)
                    .map(|&unit| char::from(unit.to_ne_bytes()[0]))
                    .collect::<String>()
            };
            return [text(&names.sysname), text(&names.version), text(&names.release), text(&names.machine)];
        }
    }
    let version = System::long_os_version().unwrap_or_default();
    let release = System::kernel_version().unwrap_or_default();
    let machine = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
    ["Windows_NT".to_owned(), version, release, machine.to_owned()]
}

/// Describe a failed call in the object that Node's library passes in.
pub(super) fn describe_error(target: &Value<'_>, syscall: &str, code: i32) -> Result<()> {
    let Some(target) = target.as_object() else { return Ok(()) };
    let (name, message) = errno::describe(code);
    target.set("syscall", syscall)?;
    target.set("code", name)?;
    target.set("message", message)?;
    target.set("errno", code)
}

fn home() -> Option<String> {
    std::env::home_dir().map(|path| path.to_string_lossy().into_owned())
}

fn user_info<'js>(ctx: Ctx<'js>, options: Value<'js>, _error: Value<'js>) -> Result<Object<'js>> {
    let encoding = options.as_object().map(|options| options.get::<_, Value>("encoding")).transpose()?;
    let encoding = Encoding::from_name(encoding.as_ref());
    let text = |text: String| super::fs::encoded(&ctx, text.into_bytes(), encoding);
    #[cfg(unix)]
    let (uid, gid, name, home, shell) = {
        // SAFETY: these calls cannot fail and take no pointers.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        let (name, home, shell) = account(uid).unwrap_or_default();
        (f64::from(uid), f64::from(gid), name, home, Some(shell))
    };
    #[cfg(not(unix))]
    let (uid, gid, name, home, shell) =
        (-1.0, -1.0, std::env::var("USERNAME").unwrap_or_default(), home().unwrap_or_default(), None::<String>);
    Ok(object!(ctx;
        "uid" => uid,
        "gid" => gid,
        "username" => text(name)?,
        "homedir" => text(home)?,
        "shell" => match shell {
            Some(shell) => text(shell)?,
            None => Value::new_null(ctx.clone()),
        },
    ))
}

/// The name, home directory and shell of a user.
#[cfg(unix)]
fn account(uid: libc::uid_t) -> Option<(String, String, String)> {
    use std::ffi::CStr;

    let mut buffer = vec![0; 16 * 1024];
    // SAFETY: zeros are valid in a plain structure of numbers and pointers.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    // SAFETY: the entry points into the buffer, which outlives every read below.
    let status = unsafe { libc::getpwuid_r(uid, &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found) };
    if status != 0 || found.is_null() {
        return None;
    }
    let text = |field: *const libc::c_char| {
        if field.is_null() {
            return String::new();
        }
        // SAFETY: the call above set the field to a C string in the buffer.
        unsafe { CStr::from_ptr(field) }.to_string_lossy().into_owned()
    };
    Some((text(entry.pw_name), text(entry.pw_dir), text(entry.pw_shell)))
}

/// Get the priority of a process, or libuv's number for the error.
fn priority_of(pid: u32) -> std::result::Result<i32, i32> {
    #[cfg(unix)]
    {
        // SAFETY: the call takes and returns only numbers.
        let priority = unsafe { libc::getpriority(libc::PRIO_PROCESS as _, pid as _) };
        // -1 is also a valid priority. The call only fails for a process that does not exist.
        if priority == -1 && crate::node::process::kill(pid.cast_signed(), 0) == errno::number("ESRCH") {
            return Err(errno::number("ESRCH"));
        }
        Ok(priority)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Err(errno::number("ENOSYS"))
    }
}

fn get_priority<'js>(pid: u32, error: Value<'js>) -> Result<Option<i32>> {
    match priority_of(pid) {
        Ok(priority) => Ok(Some(priority)),
        Err(code) => describe_error(&error, "uv_os_getpriority", code).map(|()| None),
    }
}

fn set_priority<'js>(pid: u32, priority: i32, error: Value<'js>) -> Result<i32> {
    #[cfg(unix)]
    // SAFETY: the call takes and returns only numbers.
    let code = match unsafe { libc::setpriority(libc::PRIO_PROCESS as _, pid as _, priority) } {
        0 => return Ok(0),
        _ => super::fs::code_of(&std::io::Error::last_os_error()),
    };
    #[cfg(not(unix))]
    let code = {
        let _ = (pid, priority);
        errno::number("ENOSYS")
    };
    describe_error(&error, "uv_os_setpriority", code)?;
    Ok(code)
}

pub(super) fn os<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    binding.set("isBigEndian", cfg!(target_endian = "big"))?;
    functions!(ctx, binding;
        "getAvailableParallelism" => || std::thread::available_parallelism().map_or(1, usize::from);
        "getCPUs" => cpus;
        "getFreeMem" => || memory(System::available_memory);
        "getTotalMem" => || memory(System::total_memory);
        "getHomeDirectory" => |error: Value<'js>| -> Result<Option<String>> {
            let home = home();
            if home.is_none() {
                describe_error(&error, "uv_os_homedir", errno::number("ENOENT"))?;
            }
            Ok(home)
        };
        "getHostname" => |_error: Opt<Value<'js>>| crate::os_hostname();
        "getInterfaceAddresses" => interfaces;
        "getLoadAvg" => |target: Value<'js>| {
            let load = System::load_average().map_or([0.0; 3], |load| [load.one, load.five, load.fifteen]);
            bytes::write(&target, |bytes| {
                for (target, value) in bytes.as_chunks_mut().0.iter_mut().zip(load) {
                    *target = value.to_ne_bytes();
                }
            })
        };
        "getOSInformation" => || information().to_vec();
        "getPriority" => get_priority;
        "setPriority" => set_priority;
        "getUptime" => |_error: Opt<Value<'js>>| System::uptime().unwrap_or_default() as f64;
        "getUserInfo" => user_info;
    );
    Ok(())
}

pub(super) fn credentials<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    binding.set("implementsPosixCredentials", cfg!(unix))?;
    functions!(ctx, binding;
        "getTempDir" => || {
            let path = std::env::temp_dir().to_string_lossy().into_owned();
            match path.trim_end_matches(['/', '\\']) {
                "" => path,
                trimmed => trimmed.to_owned(),
            }
        };
    );
    #[cfg(unix)]
    functions!(ctx, binding;
        // SAFETY: the call takes no arguments and cannot fail.
        "getuid" => || unsafe { libc::getuid() };
        // SAFETY: the call takes no arguments and cannot fail.
        "geteuid" => || unsafe { libc::geteuid() };
        // SAFETY: the call takes no arguments and cannot fail.
        "getgid" => || unsafe { libc::getgid() };
        // SAFETY: the call takes no arguments and cannot fail.
        "getegid" => || unsafe { libc::getegid() };
        "getgroups" => groups;
    );
    Ok(())
}

#[cfg(unix)]
fn groups() -> Vec<libc::gid_t> {
    let mut groups = vec![0; 1024];
    // SAFETY: the call writes at most as many entries as the buffer holds.
    let count = unsafe { libc::getgroups(1024, groups.as_mut_ptr()) };
    groups.truncate(usize::try_from(count).unwrap_or_default());
    groups
}
