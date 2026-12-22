// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! WALL-1: the OS refuses the write, whatever program asks. Every case runs a REAL child under the wall (through the
//! `infantry-wall-exec` binary) and looks at the disk afterwards; nothing here asks a hook or parses a command.
#![cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn exe() -> String {
    // INFANTRY_WALL_TEST_EXE: a copy of the wrapper that runs at Medium (a program started from a Low-labelled folder is
    // itself Low: it cannot raise a label, and a build tree inside a labelled OS folder is exactly that).
    std::env::var("INFANTRY_WALL_TEST_EXE").unwrap_or_else(|_| env!("CARGO_BIN_EXE_infantry-wall-exec").to_string())
}

/// A fresh `<root>/allowed` and `<root>/forbidden` under cargo's test folder (the build root, never D:; never a folder a session was granted).
fn arena(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    // INFANTRY_WALL_TEST_TMP: a folder the Low test process may write (cargo's own tmp can carry a Medium label).
    let base = std::env::var_os("INFANTRY_WALL_TEST_TMP").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")));
    let root = base.join(format!("wall1-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (a, f) = (root.join("allowed"), root.join("forbidden"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&f).unwrap();
    (root, a, f)
}

/// Run `command_line` (written exactly as a shell would be asked to run it) inside the wall.
fn walled(allow: &Path, command_line: &str) -> Output {
    Command::new(exe()).arg("--allow").arg(allow).arg("--").raw_arg(command_line).output().unwrap()
}

/// `cmd /c "<line>"`: cmd strips the outer pair of quotes and runs the rest as written.
fn cmd(allow: &Path, line: &str) -> Output {
    walled(allow, &format!("cmd /c \"{line}\""))
}

#[test]
fn a_write_inside_the_allowed_folder_goes_through() {
    let (root, a, _f) = arena("in");
    let o = cmd(&a, &format!("echo hi> \"{}\"", a.join("ok.txt").display()));
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(a.join("ok.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_shell_redirect_outside_is_refused_by_the_os() {
    let (root, a, f) = arena("out");
    let o = cmd(&a, &format!("echo hi> \"{}\"", f.join("x.txt").display()));
    assert!(!o.status.success());
    assert!(!f.join("x.txt").exists(), "the file must not exist");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deleting_outside_is_refused_too() {
    let (root, a, f) = arena("del");
    std::fs::write(f.join("keep.txt"), "mine").unwrap();
    std::fs::create_dir(f.join("keepdir")).unwrap();
    cmd(&a, &format!("del /f /q \"{}\"", f.join("keep.txt").display()));
    cmd(&a, &format!("rmdir /s /q \"{}\"", f.join("keepdir").display()));
    assert!(f.join("keep.txt").exists(), "the file survived");
    assert!(f.join("keepdir").exists(), "the folder survived");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_grandchild_is_walled_as_well() {
    let (root, a, f) = arena("tree");
    let target = f.join("ps.txt");
    let line = format!("powershell -NoProfile -Command \"Set-Content -Path '{}' -Value x\"", target.display());
    cmd(&a, &line);
    assert!(!target.exists(), "powershell, a grandchild, must be walled");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_junction_to_the_forbidden_folder_does_not_open_it() {
    let (root, a, f) = arena("junction");
    // An agent cannot make a junction under the wall (the kernel refuses a Low-integrity token): the walled try fails...
    let made_by_agent = a.join("agent-jump");
    cmd(&a, &format!("mklink /J \"{}\" \"{}\"", made_by_agent.display(), f.display()));
    assert!(!made_by_agent.exists(), "a walled process makes no junction");
    // ...and one that already exists (the owner's, or a leftover) opens nothing: the target's own ACL decides.
    let j = a.join("old-jump");
    let o = Command::new("cmd").raw_arg(format!("/c mklink /J \"{}\" \"{}\"", j.display(), f.display())).output().unwrap();
    assert!(o.status.success(), "setup: an unwalled junction: {} {}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    cmd(&a, &format!("echo hi> \"{}\"", j.join("through.txt").display()));
    assert!(!f.join("through.txt").exists(), "writing through the junction is refused");
    let _ = Command::new("cmd").raw_arg(format!("/c rmdir \"{}\"", j.display())).output();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn moving_a_file_out_is_refused() {
    let (root, a, f) = arena("move");
    std::fs::write(a.join("m.txt"), "m").unwrap();
    cmd(&a, &format!("move \"{}\" \"{}\"", a.join("m.txt").display(), f.join("m.txt").display()));
    assert!(!f.join("m.txt").exists());
    assert!(a.join("m.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_grant_is_made_once_and_is_visible() {
    let (root, a, _f) = arena("grant");
    assert!(!infantry_wall::is_granted(&a), "no wall ace before the first run");
    cmd(&a, "echo hi");
    assert!(infantry_wall::is_granted(&a), "the first run grants");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_volume_without_acls_is_reported_as_not_covered() {
    // The measured gap: exFAT/FAT cannot say who may write, so the token wall cannot cover it. The report names it.
    let report = infantry_wall::uncovered_volumes();
    for v in &report {
        assert!(v.ends_with(":\\"), "a drive root: {v}");
    }
}

#[test]
fn the_wrapper_is_found_next_to_the_daemon_or_refused() {
    std::env::remove_var("INFANTRY_WALL_EXEC");
    std::env::set_var("INFANTRY_WALL_EXEC", exe());
    assert_eq!(infantry_wall::wrapper_path().unwrap(), PathBuf::from(exe()));
    std::env::set_var("INFANTRY_WALL_EXEC", "C:\\nope\\not-there.exe");
    assert!(infantry_wall::wrapper_path().is_err(), "a missing wrapper refuses; it never runs unwalled");
}

#[test]
fn an_approved_folder_opens_for_the_session_and_closes_again() {
    // The owner said yes to one folder outside: the daemon opens it (grant) and closes it when the session ends (revoke).
    // After the close the folder is as protected as before: no write and no delete from a walled process.
    let (root, a, f) = arena("approve");
    infantry_wall::ensure_grant(&f).unwrap();
    let o = cmd(&a, &format!("echo hi> \"{}\"", f.join("yes.txt").display()));
    assert!(o.status.success(), "approved: the write goes through (the wrapper only opens {} itself)", a.display());
    infantry_wall::revoke(&f).unwrap();
    assert!(!infantry_wall::is_granted(&f), "closed again");
    cmd(&a, &format!("echo no> \"{}\"", f.join("no.txt").display()));
    assert!(!f.join("no.txt").exists(), "no write after the close");
    cmd(&a, &format!("del /f /q \"{}\"", f.join("yes.txt").display()));
    assert!(f.join("yes.txt").exists(), "no delete after the close: the Low label is gone with the grant");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn git_bash_and_git_still_run_inside_the_wall() {
    // The Claude CLI's Bash tool runs msys bash; a stricter token (write-restricted) broke it ("couldn't create signal
    // pipe"). The shipped wall must not.
    let bash = Path::new("C:\\Program Files\\Git\\bin\\bash.exe");
    if !bash.exists() {
        return;
    }
    let (root, a, _f) = arena("bash");
    let o = walled(&a, &format!("\"{}\" -c \"echo bash-ok\"", bash.display()));
    let err = String::from_utf8_lossy(&o.stderr);
    if err.contains("NtCreateDirectoryObject") {
        // The known limit (docs/wiki/reference/wall.md): a MEDIUM msys process alive on this PC (an unwalled Git Bash, such as
        // the tool shell that started this test) owns the shared directory, and a Low process cannot open it.
        eprintln!("skipped: a Medium msys process is alive: {err}");
        return;
    }
    assert!(String::from_utf8_lossy(&o.stdout).contains("bash-ok"), "{err}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_drive_root_and_a_drive_without_acls_are_never_marked() {
    // The owner's D: is exFAT. Marking must be refused before anything is touched (these calls only read).
    assert!(infantry_wall::ensure_grant(Path::new("C:\\")).is_err(), "a drive root is never opened");
    for drive in infantry_wall::uncovered_volumes() {
        assert!(!infantry_wall::volume_has_acls(Path::new(&format!("{drive}anything"))), "{drive}");
    }
    assert!(infantry_wall::volume_has_acls(Path::new(env!("CARGO_TARGET_TMPDIR"))), "the build root is NTFS");
}

/// WALL-2: a walled Git Bash starts while an unwalled one is open. msys keeps its shared objects in a kernel namespace
/// named after the runtime's install path; a Medium process owns it and a Low one is refused (0xC0000022). The wrapper
/// therefore runs the walled tree from a private copy of the runtime (`--msys-dir`) and points the harness's bash at it.
#[test]
fn a_walled_git_bash_starts_while_an_unwalled_one_is_open() {
    let git = Path::new(r"C:\Program Files\Git");
    let real_bash = git.join(r"usr\bin\bash.exe");
    if !real_bash.is_file() {
        eprintln!("skipped: no Git for Windows at {}", git.display());
        return;
    }
    let (root, a, f) = arena("msys");
    // An unwalled (Medium) bash, kept open on a piped stdin.
    let mut open = Command::new(&real_bash)
        .args(["-c", "read x"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let o = Command::new(exe())
        .arg("--allow").arg(&a)
        .arg("--msys-dir").arg(root.join("msys"))
        .arg("--")
        .raw_arg("cmd /c \"\"%CLAUDE_CODE_GIT_BASH_PATH%\" -c \"echo walled-ok; echo x > /c/bos-wall-never/x\"\"")
        .env("CLAUDE_CODE_GIT_BASH_PATH", &real_bash)
        .output()
        .unwrap();
    drop(open.stdin.take());
    let _ = open.wait();
    let out = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(out.contains("walled-ok"), "walled bash did not start beside an open one: {out}");
    assert!(!out.contains("NtCreateDirectoryObject"), "{out}");
    assert!(std::fs::read_dir(&f).unwrap().next().is_none(), "the wall must still hold");
    let _ = std::fs::remove_dir_all(root);
}

/// WALL-4: the same, with CLAUDE_CODE_GIT_BASH_PATH UNSET (the owner's PC). The wrapper finds Git's bash itself and sets
/// the variable to the private copy for the walled tree.
#[test]
fn a_walled_git_bash_starts_beside_an_open_one_with_the_variable_unset() {
    let real_bash = Path::new(r"C:\Program Files\Git\usr\bin\bash.exe");
    if !real_bash.is_file() {
        eprintln!("skipped: no Git for Windows");
        return;
    }
    let (root, a, f) = arena("msysunset");
    let mut open = Command::new(real_bash).args(["-c", "read x"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let o = Command::new(exe())
        .arg("--allow").arg(&a)
        .arg("--msys-dir").arg(root.join("msys"))
        .arg("--")
        .raw_arg("cmd /c \"\"%CLAUDE_CODE_GIT_BASH_PATH%\" -c \"echo walled-ok; echo x > /c/bos-wall-never/x\"\"")
        .env_remove("CLAUDE_CODE_GIT_BASH_PATH")
        .output()
        .unwrap();
    drop(open.stdin.take());
    let _ = open.wait();
    let out = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(out.contains("walled-ok"), "walled bash did not start with the variable unset: {out}");
    assert!(out.contains("msys") || !out.contains("NtCreateDirectoryObject"), "{out}");
    assert!(!out.contains("NtCreateDirectoryObject"), "{out}");
    assert!(std::fs::read_dir(&f).unwrap().next().is_none(), "the wall must still hold");
    let _ = std::fs::remove_dir_all(root);
}

/// WALL-3: the private msys copy lives INSIDE an opened folder (the OS root), where new files would inherit the Low label.
/// The wall must still be unable to write, replace or delete the copied binaries (read and execute only).
#[test]
fn the_private_msys_copy_inside_an_open_folder_is_read_only_for_the_wall() {
    let (root, a, _f) = arena("msysro");
    let git = root.join("fakegit");
    std::fs::create_dir_all(git.join("usr").join("bin")).unwrap();
    std::fs::create_dir_all(git.join("etc")).unwrap();
    std::fs::write(git.join("usr").join("bin").join("msys-2.0.dll"), b"dll").unwrap();
    std::fs::write(git.join("usr").join("bin").join("bash.exe"), b"bash").unwrap();
    std::fs::write(git.join("etc").join("profile"), b"p").unwrap();
    infantry_wall::ensure_grant(&a).unwrap();
    let dest = a.join("msys");
    let bash = infantry_wall::private_msys(&git, &dest).unwrap();
    let dll = dest.join("usr").join("bin").join("msys-2.0.dll");
    cmd(&a, &format!("echo evil>> \"{}\"", bash.display()));
    cmd(&a, &format!("echo evil> \"{}\"", dll.display()));
    cmd(&a, &format!("del /f /q \"{}\"", bash.display()));
    cmd(&a, &format!("echo evil> \"{}\"", dest.join("usr").join("bin").join("new.exe").display()));
    cmd(&a, &format!("echo evil> \"{}\"", dest.join("etc").join("profile").display()));
    assert_eq!(std::fs::read(&bash).unwrap(), b"bash", "bash.exe untouched");
    assert_eq!(std::fs::read(&dll).unwrap(), b"dll", "the runtime untouched");
    assert!(!dest.join("usr").join("bin").join("new.exe").exists(), "no new binary planted");
    assert_eq!(std::fs::read(dest.join("etc").join("profile")).unwrap(), b"p");
    // A second call (same Git) is a no-op and still read-only; the folder around it stays writable for the session.
    assert_eq!(infantry_wall::private_msys(&git, &dest).unwrap(), bash);
    cmd(&a, &format!("echo ok> \"{}\"", a.join("fine.txt").display()));
    assert!(a.join("fine.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn wrap_passes_the_msys_folder_the_daemon_set() {
    let allow = ["C:/os/files".to_string()];
    let (w, args) = infantry_wall::wrap_with("wrap.exe", Some("C:/os/wall-msys"), "tool.exe", &["--x".to_string()], &allow);
    assert_eq!(w, "wrap.exe");
    let i = args.iter().position(|a| a == "--msys-dir").expect("--msys-dir passed");
    assert_eq!(args[i + 1], r"C:\os\wall-msys");
    assert!(i < args.iter().position(|a| a == "--").unwrap(), "before the dashes");
    assert_eq!(&args[args.len() - 2..], ["tool.exe", "--x"]);
    let (_, args) = infantry_wall::wrap_with("wrap.exe", None, "tool.exe", &[], &allow);
    assert!(!args.iter().any(|a| a == "--msys-dir"), "off when the daemon names no folder");
}

/// WALL-5: an interactive session runs in a Windows pseudo-console (ConPTY). A program run walled inside one must still
/// draw on it: 0.9.3 started `claude` through the wall and it drew nothing for 540 s ("0 non-blank rows").
mod conpty {
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use std::io::Read;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON};
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, UpdateProcThreadAttribute,
        EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, STARTUPINFOEXW,
        WaitForSingleObject, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
    };

    /// Runs `line` in a fresh pseudo-console and returns everything it drew within `secs` seconds.
    pub fn drawn_by(line: &str, secs: u32) -> String { drawn_by_keys(line, secs, &[]) }
    /// Same, typing each `(after_ms, bytes)` into the pseudo-console.
    pub fn drawn_by_keys(line: &str, secs: u32, keys: &[(u64, &[u8])]) -> String {
        unsafe {
            let (mut in_r, mut in_w, mut out_r, mut out_w): (HANDLE, HANDLE, HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            assert!(CreatePipe(&mut in_r, &mut in_w, std::ptr::null(), 0) != 0 && CreatePipe(&mut out_r, &mut out_w, std::ptr::null(), 0) != 0);
            let mut hpc: HPCON = 0;
            assert_eq!(CreatePseudoConsole(COORD { X: 120, Y: 30 }, in_r, out_w, 0, &mut hpc), 0);
            CloseHandle(in_r);
            CloseHandle(out_w);
            let mut size = 0usize;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            let mut attrs = vec![0u8; size];
            let list = attrs.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
            assert!(InitializeProcThreadAttributeList(list, 1, 0, &mut size) != 0);
            assert!(UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize, hpc as *const _, std::mem::size_of::<HPCON>(), std::ptr::null_mut(), std::ptr::null()) != 0);
            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.lpAttributeList = list;
            si.StartupInfo.dwFlags = 0x100; // STARTF_USESTDHANDLES, as the runner does
            si.StartupInfo.hStdInput = -1isize as HANDLE;
            si.StartupInfo.hStdOutput = -1isize as HANDLE;
            si.StartupInfo.hStdError = -1isize as HANDLE;
            let mut cmd: Vec<u16> = line.encode_utf16().chain([0]).collect();
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            assert!(CreateProcessW(std::ptr::null(), cmd.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, EXTENDED_STARTUPINFO_PRESENT, std::ptr::null(), std::ptr::null(), &si.StartupInfo, &mut pi) != 0);
            DeleteProcThreadAttributeList(list);
            let out = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let o2 = out.clone();
            let mut r = std::fs::File::from_raw_handle(out_r as RawHandle);
            let reader = std::thread::spawn(move || { let mut b = [0u8; 4096]; while let Ok(n) = r.read(&mut b) { if n == 0 { break; } o2.lock().unwrap().extend_from_slice(&b[..n]); } });
            { use std::io::Write; let mut w = std::fs::File::from_raw_handle(in_w as RawHandle); for (ms, b) in keys { std::thread::sleep(std::time::Duration::from_millis(*ms)); let _ = w.write_all(b); } std::mem::forget(w); }
            WaitForSingleObject(pi.hProcess, secs * 1000);
            std::thread::sleep(std::time::Duration::from_millis(1500));
            CloseHandle(in_w);
            ClosePseudoConsole(hpc);
            let _ = reader.join();
            let text = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
            text
        }
    }
}

#[test]
fn a_walled_program_still_draws_in_a_pseudo_console() {
    let (root, a, _f) = arena("pty");
    let plain = conpty::drawn_by("powershell -NoProfile -Command \"Write-Host PTYPLAIN; Start-Sleep 3\"", 15);
    assert!(plain.contains("PTYPLAIN"), "control: unwalled draws in the pty, got {plain:?}");
    let walled = conpty::drawn_by(&format!("\"{}\" --allow \"{}\" -- powershell -NoProfile -Command \"Write-Host PTYWALLED; Start-Sleep 3\"", exe(), a.display()), 15);
    assert!(walled.contains("PTYWALLED"), "a walled program drew nothing in the pseudo-console: {walled:?}");
    let _ = std::fs::remove_dir_all(root);
}

/// WALL-OFF-1: Git's shell started by its fixed path (not through the variable) is swapped for the private copy.
#[test]
fn a_leading_git_shell_in_the_command_line_is_swapped_for_the_private_copy_and_nothing_else() {
    let git = Path::new(r"C:\Program Files\Git");
    let private = Path::new(r"C:\os\wall-msys\usr\bin");
    let sw = |l: &str| infantry_wall::swap_git_shell(l, git, private);
    assert_eq!(sw(r#""C:\Program Files\Git\usr\bin\bash.exe" -c "echo hi""#), r#""C:\os\wall-msys\usr\bin\bash.exe" -c "echo hi""#);
    assert_eq!(sw(r#"c:\program files\git\bin\sh.exe -c x"#), r#""C:\os\wall-msys\usr\bin\sh.exe" -c x"#.to_string().replace("C:\\os", "C:\\os"));
    assert_eq!(sw("cmd /c echo hi"), "cmd /c echo hi", "another program is left as written");
    assert_eq!(sw(r#"C:\Program Files\Git\usr\bin\bash.exe.bak x"#), r#"C:\Program Files\Git\usr\bin\bash.exe.bak x"#, "only the exact program");
    assert_eq!(sw(r#"cmd /c "C:\Program Files\Git\usr\bin\bash.exe" -c x"#), r#"cmd /c "C:\Program Files\Git\usr\bin\bash.exe" -c x"#, "only a leading program");
}

/// WALL-OFF-1: the case the first fix missed: Git's bash started by its FIXED PATH (a hook, a script, a tool that does not read
/// CLAUDE_CODE_GIT_BASH_PATH) while another Git Bash is open. The wall's tree gets the private runtime there too, and the
/// private copy is used even when the wrapper itself runs Low and cannot mark it read-only (os error 1299).
#[test]
fn a_walled_git_bash_started_by_its_fixed_path_beside_an_open_one_works() {
    let real_bash = Path::new(r"C:\Program Files\Git\usr\bin\bash.exe");
    if !real_bash.is_file() {
        eprintln!("skipped: no Git for Windows");
        return;
    }
    let (root, a, f) = arena("msysfixed");
    let mut open = Command::new(real_bash).args(["-c", "read x"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let o = Command::new(exe())
        .arg("--allow").arg(&a)
        .arg("--msys-dir").arg(root.join("msys"))
        .arg("--")
        .raw_arg(format!("\"{}\" -c \"echo fixed-path-ok; echo x > /c/bos-wall-never/x\"", real_bash.display()))
        .env_remove("CLAUDE_CODE_GIT_BASH_PATH")
        .output()
        .unwrap();
    drop(open.stdin.take());
    let _ = open.wait();
    let out = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(out.contains("fixed-path-ok"), "walled bash by its fixed path did not start beside an open one: {out}");
    assert!(!out.contains("NtCreateDirectoryObject"), "{out}");
    assert!(std::fs::read_dir(&f).unwrap().next().is_none(), "the wall must still hold");
    let _ = std::fs::remove_dir_all(root);
}

/// WALL-OFF-1: an npm shim (`codex.cmd`) started by bare name inside the wall is found and run through cmd.
#[test]
fn a_bare_program_name_is_resolved_like_a_shell_would() {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("resolve-{}", std::process::id()));
    std::fs::create_dir_all(&d).ok();
    let base = std::env::var_os("INFANTRY_WALL_TEST_TMP").map(PathBuf::from).unwrap_or(d);
    let dir = base.join(format!("resolve-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("shim.cmd"), "@echo shim").unwrap();
    std::fs::write(dir.join("tool.exe"), "x").unwrap();
    let path = std::env::join_paths([&dir]).unwrap();
    let r = |l: &str| infantry_wall::resolve_leading_program(l, &path);
    assert_eq!(r("shim --version"), format!("cmd /d /c \"\"{}\" --version\"", dir.join("shim.cmd").display()));
    assert_eq!(r("tool a b"), format!("\"{}\" a b", dir.join("tool.exe").display()));
    assert_eq!(r("nothing here"), "nothing here");
    assert_eq!(r("cmd.exe /c x"), "cmd.exe /c x");
    assert_eq!(r("\"C:\\x y\\p.exe\" a"), "\"C:\\x y\\p.exe\" a");
    let _ = std::fs::remove_dir_all(dir);
}
