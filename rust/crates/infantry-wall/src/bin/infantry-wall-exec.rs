// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! `infantry-wall-exec [--mode low|ac] [--cwd DIR] -- PROGRAM ARGS...` runs the program walled and exits with its code.
//! `--msys-dir DIR` (or INFANTRY_WALL_MSYS_DIR): run Git Bash from a private msys copy in DIR (WALL-2). Git is found by
//! itself when CLAUDE_CODE_GIT_BASH_PATH is unset (WALL-4).
//! `infantry-wall-exec grant [--mode M] DIR...` lets the wall write under each DIR.
//! `infantry-wall-exec probe-dir DIR` prints whether this process may add a file to DIR (creates nothing).
fn main() {
    #[cfg(windows)]
    std::process::exit(real());
    #[cfg(not(windows))]
    {
        eprintln!("infantry-wall-exec: Windows only");
        std::process::exit(2);
    }
}

#[cfg(windows)]
fn real() -> i32 {
    use infantry_wall::*;
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = Mode::Low;
    let mut cwd: Option<std::path::PathBuf> = None;
    let mut allow: Vec<std::path::PathBuf> = Vec::new();
    let mut msys_dir: Option<std::path::PathBuf> = None;
    let cmd = args.first().cloned().unwrap_or_default();
    if cmd == "probe-dir" {
        return match can_add_file(std::path::Path::new(&args[1])) {
            Ok(()) => { println!("ALLOWED {}", args[1]); 0 }
            Err(c) => { println!("DENIED({c}) {}", args[1]); 1 }
        };
    }
    if cmd == "probe-tcp" {
        let r = std::net::TcpStream::connect_timeout(&args[1].parse().expect("addr"), std::time::Duration::from_secs(3));
        println!("{} {}", if r.is_ok() { "CONNECTED" } else { "REFUSED" }, args[1]);
        return r.is_err() as i32;
    }
    let grant_mode = cmd == "grant";
    if cmd == "status" {
        println!("not covered (no ACLs on these drives): {:?}", uncovered_volumes());
        return 0;
    }
    if cmd == "revoke" {
        for d in &args[1..] { match revoke(std::path::Path::new(d)) { Ok(()) => println!("revoked {d}"), Err(e) => { eprintln!("revoke {d}: {e}"); return 1; } } }
        return 0;
    }
    if grant_mode { args.remove(0); }
    while let Some(a) = args.first().cloned() {
        match a.as_str() {
            "--mode" => { mode = Mode::parse(&args[1]).expect("mode low|ac"); args.drain(0..2); }
            "--allow" => { allow.push(args[1].clone().into()); args.drain(0..2); }
            "--msys-dir" => { msys_dir = Some(args[1].clone().into()); args.drain(0..2); }
            "--cwd" => { cwd = Some(args[1].clone().into()); args.drain(0..2); }
            "--" => { args.remove(0); break; }
            _ => break,
        }
    }
    if mode == Mode::Low {
        for d in &allow {
            // A folder the wall cannot open (a drive with no ACLs, a folder the account does not own) stays closed to the
            // session; the start goes on and says so.
            if let Err(e) = ensure_grant(d) { eprintln!("infantry-wall-exec: warning: {} stays read-only for this session: {e}", d.display()); }
        }
    }
    if grant_mode {
        for d in &args {
            match grant(std::path::Path::new(d), mode) { Ok(()) => println!("granted {d}"), Err(e) => { eprintln!("grant {d}: {e}"); return 1; } }
        }
        return 0;
    }
    // WALL-2: run the walled tree's Git Bash from a private copy of the msys runtime (its own shared-object namespace), so
    // it starts while an unwalled Git Bash is open. Off unless the caller names a folder (`--msys-dir` or INFANTRY_WALL_MSYS_DIR).
    let mut private: Option<(std::path::PathBuf, std::path::PathBuf)> = None;
    if let Some(dir) = msys_dir.or_else(|| std::env::var_os("INFANTRY_WALL_MSYS_DIR").map(Into::into)) {
        if let Some(bash) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").filter(|v| !v.is_empty()).map(std::path::PathBuf::from).or_else(find_git_bash).and_then(|b| git_root_of_bash(&b).map(|r| (b, r))) {
            match private_msys(&bash.1, &dir) {
                Ok(p) => {
                    std::env::set_var("CLAUDE_CODE_GIT_BASH_PATH", &p);
                    // WALL-OFF-1: every msys program the walled tree starts by name (bash, sh, sed ...) is the private copy.
                    if let Some(bin) = p.parent() {
                        let old = std::env::var_os("PATH").unwrap_or_default();
                        let mut paths = vec![bin.to_path_buf()];
                        paths.extend(std::env::split_paths(&old));
                        if let Ok(joined) = std::env::join_paths(paths) {
                            std::env::set_var("PATH", joined);
                        }
                        private = Some((bash.1.clone(), bin.to_path_buf()));
                    }
                }
                Err(e) => eprintln!("infantry-wall-exec: warning: no private msys runtime ({e}); a walled Git Bash may fail while another is open"),
            }
        }
    }
    // The wrapped command goes on as written (see raw_tail_after_dashes); the quoted join is only the fallback.
    let mut line = raw_tail_after_dashes().unwrap_or_else(|| args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "));
    // A bare program name is resolved here (an npm shim is a .cmd that CreateProcess does not find by name).
    line = resolve_leading_program(&line, &std::env::var_os("PATH").unwrap_or_default());
    // Git's own shell started by its fixed path would use the runtime a Medium Git Bash may hold: use the private copy.
    if let Some((root, bin)) = &private {
        line = swap_git_shell(&line, root, bin);
    }
    match run_walled(mode, &line, cwd.as_deref()) {
        Ok(c) => c as i32,
        Err(e) => { eprintln!("infantry-wall-exec: {e}"); 125 }
    }
}
