// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The Windows half of the wall: token, job object, AppContainer, and the ACL grant.
use crate::Mode;
use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::Isolation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::{GetLogicalDrives, GetVolumeInformationW};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Threading::*;

const APPCONTAINER_NAME: &str = "infantry.wall.measure";
const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: usize = 0x0002_0009;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last() -> io::Error {
    io::Error::last_os_error()
}

unsafe fn sid_of(s: &str) -> io::Result<PSID> {
    let mut p: PSID = null_mut();
    if ConvertStringSidToSidW(wide(s).as_ptr(), &mut p) == 0 {
        return Err(last());
    }
    Ok(p)
}

unsafe fn low_integrity_token() -> io::Result<HANDLE> {
    let mut cur: HANDLE = null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT, &mut cur) == 0 {
        return Err(last());
    }
    let mut dup: HANDLE = null_mut();
    let ok = DuplicateTokenEx(cur, 0x0200_0000u32, null(), SecurityImpersonation, TokenPrimary, &mut dup);
    CloseHandle(cur);
    if ok == 0 {
        return Err(last());
    }
    let tml = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: sid_of("S-1-16-4096")?, Attributes: SE_GROUP_INTEGRITY as u32 } };
    if SetTokenInformation(dup, TokenIntegrityLevel, &tml as *const _ as *const _, std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32) == 0 {
        return Err(last());
    }
    Ok(dup)
}

/// The AppContainer's SID string (creates the profile on first use).
pub fn appcontainer_sid() -> io::Result<String> {
    unsafe {
        let mut sid: PSID = null_mut();
        let hr = CreateAppContainerProfile(wide(APPCONTAINER_NAME).as_ptr(), wide("Infantry wall").as_ptr(), wide("WALL-1 measurement").as_ptr(), null(), 0, &mut sid);
        if hr != 0 {
            let hr2 = DeriveAppContainerSidFromAppContainerName(wide(APPCONTAINER_NAME).as_ptr(), &mut sid);
            if hr2 != 0 {
                return Err(io::Error::other(format!("appcontainer profile: hr={hr:#x}/{hr2:#x}")));
            }
        }
        let mut s: *mut u16 = null_mut();
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return Err(last());
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(s, n)))
    }
}

/// Let the wall write under `dir` (and everything it will hold): the Low label, inherited. `Mode::AppContainer` (measured
/// only) names the container's SID in an ACE instead. The caller must own the folder (the owner's own account does).
pub fn grant(dir: &Path, mode: Mode) -> io::Result<()> {
    match mode {
        Mode::Low => unsafe { grant_low(dir) },
        Mode::AppContainer => unsafe { grant_sid(dir, &appcontainer_sid()?, MODIFY) },
    }
}

/// Run `cmdline` walled, with the caller's standard handles, and wait. The whole tree dies with the returned call
/// (job object, kill on close). Returns the child's exit code.
pub fn run_walled(mode: Mode, cmdline: &str, cwd: Option<&Path>) -> io::Result<u32> {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of_val(&info) as u32);

        let mut si: STARTUPINFOEXW = std::mem::zeroed();
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
        si.StartupInfo.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
        si.StartupInfo.hStdError = GetStdHandle(STD_ERROR_HANDLE);
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let mut cmd = wide(cmdline);
        let cwd_w = cwd.map(|c| wide(&c.display().to_string()));
        let cwd_p = cwd_w.as_ref().map_or(null(), |w| w.as_ptr());
        let flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;
        let ok = match mode {
            Mode::AppContainer => {
                let sid = sid_of(&appcontainer_sid()?)?;
                // Capability SIDs (network): the wall's caller names them; none by default (measured: no network at all).
                let mut cap_list: Vec<SID_AND_ATTRIBUTES> = std::env::var("INFANTRY_WALL_CAPS")
                    .unwrap_or_default()
                    .split(',')
                    .filter(|x| !x.is_empty())
                    .map(|c| SID_AND_ATTRIBUTES { Sid: sid_of(c).unwrap(), Attributes: 4 /* SE_GROUP_ENABLED */ })
                    .collect();
                let caps = SECURITY_CAPABILITIES { AppContainerSid: sid, Capabilities: if cap_list.is_empty() { null_mut() } else { cap_list.as_mut_ptr() }, CapabilityCount: cap_list.len() as u32, Reserved: 0 };
                let mut size = 0usize;
                InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
                let mut buf = vec![0u8; size];
                let list = buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
                InitializeProcThreadAttributeList(list, 1, 0, &mut size);
                UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &caps as *const _ as *const _, std::mem::size_of::<SECURITY_CAPABILITIES>(), null_mut(), null());
                si.lpAttributeList = list;
                CreateProcessW(null(), cmd.as_mut_ptr(), null(), null(), 1, flags | EXTENDED_STARTUPINFO_PRESENT, null(), cwd_p, &si.StartupInfo, &mut pi)
            }
            Mode::Low => {
                let tok = low_integrity_token()?;
                let ok = CreateProcessAsUserW(tok, null(), cmd.as_mut_ptr(), null(), null(), 1, flags, null(), cwd_p, &si.StartupInfo, &mut pi);
                CloseHandle(tok);
                ok
            }
        };
        if ok == 0 {
            return Err(last());
        }
        AssignProcessToJobObject(job, pi.hProcess);
        ResumeThread(pi.hThread);
        WaitForSingleObject(pi.hProcess, INFINITE);
        let mut code = 0u32;
        GetExitCodeProcess(pi.hProcess, &mut code);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        CloseHandle(job);
        Ok(code)
    }
}

/// Access-check probe (creates nothing): can this process open `dir` with permission to ADD a file to it?
pub fn can_add_file(dir: &Path) -> Result<(), i32> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .access_mode(0x2 /* FILE_ADD_FILE */ | 0x4 /* FILE_ADD_SUBDIRECTORY */)
        .share_mode(7)
        .custom_flags(0x0200_0000 /* FILE_FLAG_BACKUP_SEMANTICS */)
        .open(dir)
        .map(|_| ())
        .map_err(|e| e.raw_os_error().unwrap_or(-1))
}

/// One inheritable "modify" ACE for `sid_str` on `dir`, written with the API (icacls cannot name an SID that no account
/// owns). `SetNamedSecurityInfoW` also pushes the ACE down to the children that inherit.
unsafe fn grant_sid(dir: &Path, sid_str: &str, mask: u32) -> io::Result<()> {
    let path = wide(&dir.display().to_string());
    let mut old: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let rc = GetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut old, null_mut(), &mut sd);
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let sid = sid_of(sid_str)?;
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
        Trustee: TRUSTEE_W { pMultipleTrustee: null_mut(), MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE, TrusteeForm: TRUSTEE_IS_SID, TrusteeType: TRUSTEE_IS_UNKNOWN, ptstrName: sid as *mut u16 },
    };
    let mut new: *mut ACL = null_mut();
    let rc = SetEntriesInAclW(1, &ea, old, &mut new);
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let rc = SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), new, null_mut());
    LocalFree(new as _);
    LocalFree(sd as _);
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

/// True when `dir` already carries the Low label (so a start does not rewrite a big tree's security again).
pub fn is_granted(dir: &Path) -> bool {
    has_low_label(dir)
}

fn has_low_label(dir: &Path) -> bool {
    unsafe {
        let path = wide(&dir.display().to_string());
        let mut sacl: *mut ACL = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        if GetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, 0x10, null_mut(), null_mut(), null_mut(), &mut sacl, &mut sd) != 0 || sacl.is_null() {
            return false;
        }
        let mut found = false;
        for i in 0..(*sacl).AceCount as u32 {
            let mut ace: *mut core::ffi::c_void = null_mut();
            if GetAce(sacl, i, &mut ace) != 0 && (*(ace as *const ACE_HEADER)).AceType == 0x11 /* SYSTEM_MANDATORY_LABEL_ACE */ {
                // Only a LOW (or lower) label opens a folder to the wall: an inherited Medium or High label (a parent the wall
                // keeps read only, or Windows' own) is not a grant. The label SID follows the 8-byte ACE header and mask.
                let sid = (ace as *const u8).add(8) as *mut core::ffi::c_void;
                let n = *GetSidSubAuthorityCount(sid) as u32;
                if n > 0 && *GetSidSubAuthority(sid, n - 1) <= 0x1000 {
                    found = true;
                }
            }
        }
        LocalFree(sd as _);
        found
    }
}

/// The ACE this crate adds for its owner: allow, the user's SID, exactly WRITE_OWNER, inheritable. Found by that exact shape,
/// so [revoke] removes ours and never an ACE the owner made.
unsafe fn find_wo_ace(dacl: *mut ACL, user: PSID) -> Option<u32> {
    for i in 0..(*dacl).AceCount as u32 {
        let mut ace: *mut core::ffi::c_void = null_mut();
        if GetAce(dacl, i, &mut ace) == 0 {
            continue;
        }
        let h = &*(ace as *const ACE_HEADER);
        if h.AceType == 0 && h.AceFlags & 0x3 == 0x3 {
            let a = &*(ace as *const ACCESS_ALLOWED_ACE);
            if a.Mask == WRITE_OWNER_RIGHT && EqualSid(&a.SidStart as *const _ as PSID, user) != 0 {
                return Some(i);
            }
        }
    }
    None
}

fn has_user_write_owner(dir: &Path) -> bool {
    unsafe {
        let path = wide(&dir.display().to_string());
        let mut dacl: *mut ACL = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        if GetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut dacl, null_mut(), &mut sd) != 0 || dacl.is_null() {
            return false;
        }
        let found = match current_user_sid().and_then(|s| sid_of(&s)) {
            Ok(u) => find_wo_ace(dacl, u).is_some(),
            Err(_) => false,
        };
        LocalFree(sd as _);
        found
    }
}

/// Grant once: a folder that already carries the ACE and label is left alone; a folder that does not exist is skipped.
pub fn ensure_grant(dir: &Path) -> io::Result<()> {
    // Never make a folder here: an allowed entry that does not exist (a stale project path) is not the wall's to create.
    if !dir.is_dir() {
        return Ok(());
    }
    // A whole drive is never marked (an allowed folder is a folder), and a drive whose file system keeps no ACLs or labels
    // (FAT, exFAT) cannot be marked at all: the call is refused before anything is touched.
    if dir.parent().is_none_or(|p| p.as_os_str().is_empty()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "a drive root is never opened for a session"));
    }
    if !volume_has_acls(dir) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "this drive keeps no ACLs: the wall cannot mark a folder on it"));
    }
    if is_granted(dir) {
        return Ok(());
    }
    grant(dir, Mode::Low)
}

/// False for a path on a drive whose file system keeps no ACLs (FAT, exFAT). Anything else (also a path with no drive letter)
/// is true.
pub fn volume_has_acls(path: &Path) -> bool {
    const FILE_PERSISTENT_ACLS: u32 = 0x8;
    let s = path.display().to_string();
    let b = s.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return true;
    }
    let root = format!("{}:\\", b[0] as char);
    let mut flags = 0u32;
    unsafe {
        let ok = GetVolumeInformationW(wide(&root).as_ptr(), null_mut(), 0, null_mut(), null_mut(), &mut flags, null_mut(), 0);
        ok == 0 || flags & FILE_PERSISTENT_ACLS != 0
    }
}

/// Close `dir` again: the Low label comes off, and so does the one WRITE_OWNER ACE [grant] added for the owner (the
/// folder's other entries are untouched).
pub fn revoke(dir: &Path) -> io::Result<()> {
    unsafe {
        let path = wide(&dir.display().to_string());
        // The label first (it needs the WRITE_OWNER right the ACE gives).
        let mut empty = [0u8; 8];
        let acl = empty.as_mut_ptr() as *mut ACL;
        InitializeAcl(acl, 8, 2);
        let rc = SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, 0x10, null_mut(), null_mut(), null_mut(), acl);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let mut old: *mut ACL = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let rc = GetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut old, null_mut(), &mut sd);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let user = sid_of(&current_user_sid()?)?;
        if let Some(i) = find_wo_ace(old, user) {
            DeleteAce(old, i);
            let rc = SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), old, null_mut());
            LocalFree(sd as _);
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc as i32));
            }
        } else {
            LocalFree(sd as _);
        }
        Ok(())
    }
}

/// The drive roots (`D:\`) whose file system keeps no ACLs (FAT, exFAT): the token wall cannot protect them, because the
/// file system has no way to say who may write. The owner is told, never left to assume the wall covers them.
pub fn uncovered_volumes() -> Vec<String> {
    const FILE_PERSISTENT_ACLS: u32 = 0x8;
    let mut out = Vec::new();
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let (mut flags, mut fs) = (0u32, [0u16; 32]);
            let ok = GetVolumeInformationW(wide(&root).as_ptr(), null_mut(), 0, null_mut(), null_mut(), &mut flags, fs.as_mut_ptr(), 32);
            if ok != 0 && flags & FILE_PERSISTENT_ACLS == 0 {
                out.push(root);
            }
        }
    }
    out
}

/// The wrapper program: `INFANTRY_WALL_EXEC`, else `infantry-wall-exec.exe` next to the running program. A wrapper that is
/// not there is an error (the caller refuses to start the session): the wall never silently runs unwalled.
pub fn wrapper_path() -> io::Result<std::path::PathBuf> {
    let p = match std::env::var_os("INFANTRY_WALL_EXEC") {
        Some(v) => std::path::PathBuf::from(v),
        None => std::env::current_exe()?.with_file_name("infantry-wall-exec.exe"),
    };
    if p.is_file() {
        Ok(p)
    } else {
        Err(io::Error::new(io::ErrorKind::NotFound, format!("the wall is on but its wrapper {} is missing; the session is not started unwalled", p.display())))
    }
}

/// Label `dir` Low integrity, inherited by what it holds: a Low-integrity process may then write there. Written through the
/// API with the label alone (icacls asks for the whole SACL, which needs a privilege the owner's token does not hold).
unsafe fn label_low(dir: &Path) -> io::Result<()> {
    label_dir(dir, "S-1-16-4096")
}

/// WALL-3: the Medium label (inherited) on `dir`: a Low process cannot write, replace or delete what it holds, even when
/// the folder around it is open (new files would otherwise inherit that folder's Low label).
unsafe fn label_medium(dir: &Path) -> io::Result<()> {
    label_dir(dir, "S-1-16-8192")
}

unsafe fn label_dir(dir: &Path, level_sid: &str) -> io::Result<()> {
    let mut sacl = vec![0u8; 256];
    let acl = sacl.as_mut_ptr() as *mut ACL;
    if InitializeAcl(acl, 256, 2 /* ACL_REVISION */) == 0 {
        return Err(last());
    }
    if AddMandatoryAce(acl, 2, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE, 1 /* NO_WRITE_UP */, sid_of(level_sid)?) == 0 {
        return Err(last());
    }
    let path = wide(&dir.display().to_string());
    let rc = SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, 0x10 /* LABEL_SECURITY_INFORMATION */, null_mut(), null_mut(), null_mut(), acl);
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

const MODIFY: u32 = 0x0013_01BF; // FILE_GENERIC_READ | WRITE | EXECUTE | DELETE
const WRITE_OWNER_RIGHT: u32 = 0x0008_0000;

/// The wall's grant on one folder: the Low label (a Low-integrity token may write here), inherited. To set a label the
/// caller needs WRITE_OWNER, which the owner's own ACL does not hold, so the caller gets that right on the folder first
/// (its own account, that one right, nothing wider; [revoke] takes it away again).
unsafe fn grant_low(dir: &Path) -> io::Result<()> {
    if !has_user_write_owner(dir) {
        grant_sid(dir, &current_user_sid()?, WRITE_OWNER_RIGHT)?;
    }
    label_low(dir)
}

fn current_user_sid() -> io::Result<String> {
    unsafe {
        let mut tok: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return Err(last());
        }
        let mut n = 0u32;
        GetTokenInformation(tok, TokenUser, null_mut(), 0, &mut n);
        let mut buf = vec![0u8; n as usize];
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr() as *mut _, n, &mut n);
        CloseHandle(tok);
        if ok == 0 {
            return Err(last());
        }
        let mut s: *mut u16 = null_mut();
        if ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s) == 0 {
            return Err(last());
        }
        let mut len = 0;
        while *s.add(len) != 0 {
            len += 1;
        }
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(s, len)))
    }
}

/// The text of this program's own command line after the first ` -- `, exactly as it was written: the wrapped command is
/// passed on unchanged, so a program such as `cmd /c "..."` that reads its raw command line sees what it would have seen
/// without the wall (re-quoting the arguments would change what it means).
pub fn raw_tail_after_dashes() -> Option<String> {
    use windows_sys::Win32::System::Environment::GetCommandLineW;
    unsafe {
        let p = GetCommandLineW();
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let line = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        let i = line.find(" -- ")?;
        Some(line[i + 4..].to_string())
    }
}

/// WALL-2: msys keeps its shared objects in a kernel namespace named after the runtime's install path. An unwalled
/// (Medium) bash owns `\BaseNamedObjects\msys-2.0S5-<hash of the path>`, so a Low bash from the SAME path is refused
/// (0xC0000022). A copy of the runtime at another path has another hash, so the walled tree gets its own namespace and
/// the wall is not weakened. Copies `usr\bin` and `etc` of the Git for Windows install `git_root` into `dest` (a
/// folder under the OS folder) and mounts the rest (mingw64, usr\share, usr\lib, usr\libexec) back from the real
/// install through `etc\fstab`. A stamp of the runtime DLL's size and time skips a copy that is already current.
/// Returns the private `bash.exe`.
pub fn private_msys(git_root: &Path, dest: &Path) -> io::Result<std::path::PathBuf> {
    let src_bin = git_root.join("usr").join("bin");
    let dll = src_bin.join("msys-2.0.dll");
    let meta = std::fs::metadata(&dll)?;
    let stamp = format!("{}|{:?}|{}", meta.len(), meta.modified().ok(), git_root.display());
    let dst_bin = dest.join("usr").join("bin");
    let stamp_file = dest.join("stamp.txt");
    if std::fs::read_to_string(&stamp_file).map(|s| s == stamp).unwrap_or(false) && dst_bin.join("bash.exe").is_file() {
        return Ok(dst_bin.join("bash.exe"));
    }
    std::fs::create_dir_all(&dst_bin)?;
    // WALL-3: the copy sits inside the OS folder, which the wall may write; mark it Medium BEFORE the copy so nothing in it
    // is writable by the walled tree (read and execute only). Never marked Low-writable.
    // The hardening (read and execute only for the wall) needs a caller at Medium or above: a wrapper started from a Low-labelled
    // folder (any build run out of the OS folder) is itself Low and the system refuses the label (os error 1299). That must not
    // cost the walled tree its private runtime (WALL-OFF-1): the copy is used all the same and the warning says what is missing.
    if let Err(e) = unsafe { label_medium(dest) } {
        eprintln!("infantry-wall-exec: warning: the private msys copy could not be marked read-only ({e}); it is used as it is");
    }
    for e in std::fs::read_dir(&src_bin)? {
        let p = e?.path();
        if p.is_file() {
            std::fs::copy(&p, dst_bin.join(p.file_name().unwrap()))?;
        }
    }
    copy_tree(&git_root.join("etc"), &dest.join("etc"))?;
    let g = git_root.display().to_string().replace('\\', "/").replace(' ', "\\040");
    let mut fstab = std::fs::read_to_string(dest.join("etc").join("fstab")).unwrap_or_default();
    if !fstab.ends_with('\n') && !fstab.is_empty() {
        fstab.push('\n');
    }
    for m in ["mingw64", "usr/share", "usr/lib", "usr/libexec"] {
        if git_root.join(m).is_dir() {
            fstab.push_str(&format!("{g}/{m} /{m} ntfs binary 0 0\n"));
        }
    }
    std::fs::write(dest.join("etc").join("fstab"), fstab)?;
    std::fs::write(&stamp_file, stamp)?;
    Ok(dst_bin.join("bash.exe"))
}

/// WALL-OFF-1: the command line with a leading Git `bash.exe` / `sh.exe` (by its fixed path, quoted or not) replaced by the same
/// program of the private runtime, so a walled tree that starts Git's shell by its absolute path does not hit the Medium
/// runtime's shared-object namespace. Anything else is returned as it was.
pub fn swap_git_shell(line: &str, git_root: &Path, private_bin: &Path) -> String {
    let t = line.trim_start();
    let (quoted, rest) = match t.strip_prefix('"') {
        Some(r) => (true, r),
        None => (false, t),
    };
    for dir in [git_root.join("usr").join("bin"), git_root.join("bin")] {
        for prog in ["bash.exe", "sh.exe"] {
            let real = dir.join(prog).display().to_string();
            if rest.len() >= real.len() && rest.is_char_boundary(real.len()) && rest[..real.len()].eq_ignore_ascii_case(&real) {
                let after = &rest[real.len()..];
                let after = if quoted { after.strip_prefix('"').unwrap_or(after) } else { after };
                if !quoted && !(after.is_empty() || after.starts_with(' ')) {
                    continue;
                }
                return format!("\"{}\"{after}", private_bin.join(prog).display());
            }
        }
    }
    line.to_string()
}

/// WALL-OFF-1: the command line with its leading program found the way a shell finds it. CreateProcess does not add `.cmd` or
/// search PATHEXT, so a harness that is an npm shim (`codex`, `opencode`, `pi`) failed to start inside the wall. A bare program
/// name is looked up in `path` with `.exe`, `.com`, `.cmd`, `.bat`; an exe is named in full, a script runs through `cmd /d /c`.
/// A program given with a folder or an extension, or one not found, is left exactly as written.
pub fn resolve_leading_program(line: &str, path: &std::ffi::OsStr) -> String {
    let t = line.trim_start();
    if t.starts_with('"') {
        return line.to_string();
    }
    let end = t.find(' ').unwrap_or(t.len());
    let (name, rest) = (&t[..end], &t[end..]);
    if name.is_empty() || name.contains(['\\', '/', ':']) || Path::new(name).extension().is_some() {
        return line.to_string();
    }
    for dir in std::env::split_paths(path) {
        for ext in ["exe", "com", "cmd", "bat"] {
            let p = dir.join(format!("{name}.{ext}"));
            if p.is_file() {
                return if ext == "cmd" || ext == "bat" { format!("cmd /d /c \"\"{}\"{rest}\"", p.display()) } else { format!("\"{}\"{rest}", p.display()) };
            }
        }
    }
    line.to_string()
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.path().is_dir() {
            copy_tree(&e.path(), &t)?;
        } else {
            std::fs::copy(e.path(), t)?;
        }
    }
    Ok(())
}

/// The Git for Windows install a bash path belongs to (`<root>\bin\bash.exe` or `<root>\usr\bin\bash.exe`).
pub fn git_root_of_bash(bash: &Path) -> Option<std::path::PathBuf> {
    let bin = bash.parent()?;
    let up = bin.parent()?;
    let root = if up.file_name().is_some_and(|n| n.eq_ignore_ascii_case("usr")) { up.parent()? } else { up };
    root.join("usr").join("bin").join("msys-2.0.dll").is_file().then(|| root.to_path_buf())
}

/// WALL-4: Git's bash when the caller did not name one (CLAUDE_CODE_GIT_BASH_PATH unset, as on most PCs). Claude Code
/// finds it the same way: a `git.exe` on PATH (`<root>\cmd\git.exe`, `<root>\bin\git.exe`), then the usual installs.
/// Returns the `bash.exe` of the first Git for Windows install that has an msys runtime.
pub fn find_git_bash() -> Option<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            if d.join("git.exe").is_file() {
                // <root>\cmd, <root>\bin or <root>\mingw64\bin
                let mut up = d.parent().map(Path::to_path_buf);
                if d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin")) && d.parent().and_then(|p| p.file_name()).is_some_and(|n| n.eq_ignore_ascii_case("mingw64")) {
                    up = d.parent().and_then(Path::parent).map(Path::to_path_buf);
                }
                roots.extend(up);
            }
        }
    }
    for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(p) = std::env::var_os(var) { roots.push(Path::new(&p).join("Git")); }
    }
    if let Some(p) = std::env::var_os("LOCALAPPDATA") { roots.push(Path::new(&p).join("Programs").join("Git")); }
    roots.into_iter().find(|r| r.join("usr").join("bin").join("msys-2.0.dll").is_file()).map(|r| r.join("usr").join("bin").join("bash.exe"))
}
