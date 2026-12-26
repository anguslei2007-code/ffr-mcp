// run.rs — ff run: execute a host command with captured stdout/stderr, timeout,
// stdin, env, cwd.  Shells: none (argv), sh / bash (unix), cmd / ps / pwsh (Windows).
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::util::{jnum_f, obj, py_json, vs_owned, Args, CmdResult, Ctx};

const OUT_CAP: i64 = 196_608; // 192 KiB default capture cap per stream

fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut i = 0usize;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | bytes[i + 2] as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(T[(n >> 6) as usize & 63] as char);
        s.push(T[n as usize & 63] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push('=');
        s.push('=');
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(T[(n >> 6) as usize & 63] as char);
        s.push('=');
    }
    s
}

/// PowerShell -EncodedCommand payload: UTF-16LE base64 of the script, with
/// UTF-8 console output forced so the captured bytes are UTF-8.
fn ps_encoded(script: &str) -> String {
    let full = format!(
        "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; $OutputEncoding=[System.Text.Encoding]::UTF8; {}",
        script
    );
    let mut u = Vec::with_capacity(full.len() * 2);
    for c in full.encode_utf16() {
        u.extend_from_slice(&c.to_le_bytes());
    }
    b64(&u)
}

fn read_capped<R: Read>(mut r: R, max: usize) -> (Vec<u8>, u64) {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total += n as u64;
                if out.len() < max {
                    let take = std::cmp::min(n, max - out.len());
                    out.extend_from_slice(&buf[..take]);
                }
            }
            Err(_) => break,
        }
    }
    (out, total)
}

pub fn build_command(shell: &str, toks: &[String], cwd: Option<&str>, envs: &[String]) -> Result<Command, String> {
    let joined = toks.join(" ");
    let mut c = match shell {
        "none" | "" => {
            let mut c = Command::new(&toks[0]);
            c.args(&toks[1..]);
            c
        }
        "sh" => {
            let mut c = Command::new("sh");
            c.arg("-c").arg(&joined);
            c
        }
        "bash" => {
            let mut c = Command::new("bash");
            c.arg("-c").arg(&joined);
            c
        }
        "ps" | "pwsh" => {
            let exe = if shell == "ps" {
                if cfg!(windows) { "powershell.exe" } else { "pwsh" }
            } else {
                "pwsh"
            };
            let mut c = Command::new(exe);
            c.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &ps_encoded(&joined)]);
            c
        }
        "cmd" => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let mut c = Command::new("cmd.exe");
                c.raw_arg(format!("/D /S /C \"{}\"", joined));
                c
            }
            #[cfg(not(windows))]
            {
                return Err("ff run: --shell cmd is Windows only".to_string());
            }
        }
        other => {
            return Err(format!(
                "ff run: unknown shell '{}' (choose none, sh, bash, cmd, ps, pwsh)",
                other
            ))
        }
    };
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    for e in envs {
        if let Some(k) = e.find('=') {
            c.env(&e[..k], &e[k + 1..]);
        }
    }
    Ok(c)
}

struct RunOut {
    exit: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    ms: f64,
    timed_out: bool,
    truncated: bool,
}

fn run_captured(
    mut cmd: Command,
    stdin_data: Option<Vec<u8>>,
    timeout: f64,
    max_bytes: usize,
) -> Result<RunOut, String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let t0 = Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Err(format!("ff run: cannot start: {}", e)),
    };
    let wthread = child.stdin.take().map(|mut si| {
        let d = stdin_data.unwrap_or_default();
        thread::spawn(move || {
            let _ = si.write_all(&d);
        })
    });
    let so = child.stdout.take().unwrap();
    let se = child.stderr.take().unwrap();
    let rt = thread::spawn(move || read_capped(so, max_bytes));
    let rt2 = thread::spawn(move || read_capped(se, max_bytes));
    let mut timed_out = false;
    let mut status_code: Option<i32> = None;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                status_code = Some(st.code().unwrap_or(-1));
                break;
            }
            Ok(None) => {
                if timeout > 0.0 && t0.elapsed().as_secs_f64() > timeout {
                    #[cfg(windows)]
                    {
                        // kill the whole process tree (cmd.exe → grandchildren), not just the direct child
                        use std::os::windows::process::CommandExt as _;
                        let pid = child.id().to_string();
                        let _ = std::process::Command::new("taskkill.exe")
                            .args(["/PID", &pid, "/T", "/F"])
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .creation_flags(0x0800_0000 /*CREATE_NO_WINDOW*/)
                            .status();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => break,
        }
    }
    let (outb, out_total) = rt.join().unwrap_or((Vec::new(), 0));
    let (errb, err_total) = rt2.join().unwrap_or((Vec::new(), 0));
    if let Some(h) = wthread {
        let _ = h.join();
    }
    let ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
    let exit = if timed_out { 124 } else { status_code.unwrap_or(-1) };
    let truncated = out_total as usize > outb.len() || err_total as usize > errb.len();
    Ok(RunOut { exit, stdout: outb, stderr: errb, ms, timed_out, truncated })
}

fn emit_run(a: &Args, cx: &mut Ctx, r: &RunOut) -> CmdResult {
    if a.flag("json") {
        let v = obj(vec![
            ("exit", Value::Number(r.exit.into())),
            ("stdout", vs_owned(String::from_utf8_lossy(&r.stdout).into_owned())),
            ("stderr", vs_owned(String::from_utf8_lossy(&r.stderr).into_owned())),
            ("ms", jnum_f(r.ms)),
            ("timed_out", Value::Bool(r.timed_out)),
            ("truncated", Value::Bool(r.truncated)),
        ]);
        let _ = writeln!(cx.out, "{}", py_json(&v));
    } else {
        let _ = cx.out.write_all(&r.stdout);
        let _ = cx.err.write_all(&r.stderr);
    }
    Ok(r.exit)
}

pub fn cmd_run(a: &Args, cx: &mut Ctx) -> CmdResult {
    let toks = a.list("cmd");
    if toks.is_empty() {
        return Err("ff run: missing command".to_string());
    }
    let shell = {
        let s = a.str("shell");
        if s.is_empty() { "none".to_string() } else { s }
    };
    let cwd = a.opt_str("cwd");
    let timeout = a.float_or("timeout", 0.0);
    let max_bytes = {
        let m = a.int_or("max_bytes", OUT_CAP);
        if m <= 0 { usize::MAX } else { m as usize }
    };
    let stdin_data: Option<Vec<u8>> = if let Some(s) = a.opt_str("stdin") {
        if s == "-" {
            let mut b = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut b);
            Some(b)
        } else {
            Some(s.into_bytes())
        }
    } else if let Some(f) = a.opt_str("stdin_file") {
        Some(std::fs::read(&f).map_err(|e| format!("ff run: {}", crate::util::py_oserr(&e, &f)))?)
    } else {
        None
    };
    let envs = a.list("env");
    if a.flag("elevate") {
        return elevate_run(&shell, &toks, cwd.as_deref(), &envs, stdin_data, timeout, max_bytes, a, cx);
    }
    let cmd = build_command(&shell, &toks, cwd.as_deref(), &envs)?;
    let r = run_captured(cmd, stdin_data, timeout, max_bytes)?;
    emit_run(a, cx, &r)
}

// --------------------------------------------------------------------------- //
// --elevate (Windows UAC via ShellExecuteExW "runas"): write a temp wrapper .cmd
// that redirects output to temp files, run it elevated, wait, read the files.
// --------------------------------------------------------------------------- //
#[cfg(not(windows))]
fn elevate_run(
    _shell: &str, _toks: &[String], _cwd: Option<&str>, _envs: &[String], _stdin_data: Option<Vec<u8>>,
    _timeout: f64, _max_bytes: usize, _a: &Args, _cx: &mut Ctx,
) -> CmdResult {
    Err("ff run: --elevate is Windows only".to_string())
}

#[cfg(windows)]
fn elevate_run(
    shell: &str,
    toks: &[String],
    cwd: Option<&str>,
    envs: &[String],
    stdin_data: Option<Vec<u8>>,
    timeout: f64,
    max_bytes: usize,
    a: &Args,
    cx: &mut Ctx,
) -> CmdResult {
    imp_elevate::elevate_run(shell, toks, cwd, envs, stdin_data, timeout, max_bytes, a, cx)
}

#[cfg(windows)]
mod imp_elevate {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    struct ShellExecuteInfoW {
        cb_size: u32,
        f_mask: u32,
        hwnd: *mut c_void,
        lp_verb: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show: i32,
        h_inst_app: *mut c_void,
        lp_id_list: *mut c_void,
        lp_class: *const u16,
        hkey_class: *mut c_void,
        dw_hot_key: u32,
        u_icon: *mut c_void,
        h_process: *mut c_void,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteExW(p: *mut ShellExecuteInfoW) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
        fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    fn w(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn quote_arg(s: &str) -> String {
        // MSVCRT-style quoting for one argv element (also OK for cmd.exe).
        if !s.is_empty() && !s.contains([' ', '\t', '"', '&', '|', '<', '>', '^', '%', '!']) {
            return s.to_string();
        }
        let mut out = String::from("\"");
        let mut bs = 0usize;
        for ch in s.chars() {
            if ch == '\\' {
                bs += 1;
            } else if ch == '"' {
                for _ in 0..bs * 2 + 1 { out.push('\\'); }
                out.push('"');
                bs = 0;
            } else {
                for _ in 0..bs { out.push('\\'); }
                out.push(ch);
                bs = 0;
            }
        }
        for _ in 0..bs * 2 { out.push('\\'); }
        out.push('"');
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn elevate_run(
        shell: &str,
        toks: &[String],
        cwd: Option<&str>,
        envs: &[String],
        stdin_data: Option<Vec<u8>>,
        timeout: f64,
        max_bytes: usize,
        a: &Args,
        cx: &mut Ctx,
    ) -> CmdResult {
        let tmp = std::env::temp_dir().join(format!("ff-elev-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
        std::fs::create_dir_all(&tmp).map_err(|e| format!("ff run: {}", e))?;
        let out_f = tmp.join("out.txt");
        let err_f = tmp.join("err.txt");
        let code_f = tmp.join("code.txt");
        let wrapper = tmp.join("run.cmd");
        if let Some(d) = stdin_data {
            let _ = std::fs::write(tmp.join("stdin.txt"), d);
        }
        // body that performs the actual command
        let joined = toks.join(" ");
        let mut body = String::new();
        body.push_str("@echo off\r\n");
        if let Some(c) = cwd { body.push_str(&format!("cd /D {} >nul\r\n", quote_arg(c))); }
        for e in envs { body.push_str(&format!("set {}\r\n", e)); }
        match shell {
            "none" | "" => {
                let mut line = String::new();
                for (i, t) in toks.iter().enumerate() { if i > 0 { line.push(' '); } line.push_str(&quote_arg(t)); }
                body.push_str(&line);
            }
            "cmd" => body.push_str(&joined),
            "ps" | "pwsh" => {
                let exe = if shell == "ps" { "powershell.exe" } else { "pwsh.exe" };
                body.push_str(&format!("{} -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}\r\n", exe, super::ps_encoded(&joined)));
            }
            other => {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(format!("ff run --elevate: unknown shell '{}'", other));
            }
        }
        body.push_str(&format!(" > {} 2> {}\r\necho %ERRORLEVEL% > {}\r\n", quote_arg(&out_f.to_string_lossy()), quote_arg(&err_f.to_string_lossy()), quote_arg(&code_f.to_string_lossy())));
        std::fs::write(&wrapper, body).map_err(|e| format!("ff run: {}", e))?;

        let verb = w("runas");
        let file = w("cmd.exe");
        let params = w(&format!("/D /C {}", quote_arg(&wrapper.to_string_lossy())));
        let mut sei = ShellExecuteInfoW {
            cb_size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
            f_mask: 0x0000_0040, // SEE_MASK_NOCLOSEPROCESS
            hwnd: std::ptr::null_mut(),
            lp_verb: verb.as_ptr(),
            lp_file: file.as_ptr(),
            lp_parameters: params.as_ptr(),
            lp_directory: std::ptr::null(),
            n_show: 0, // SW_HIDE
            h_inst_app: std::ptr::null_mut(),
            lp_id_list: std::ptr::null_mut(),
            lp_class: std::ptr::null(),
            hkey_class: std::ptr::null_mut(),
            dw_hot_key: 0,
            u_icon: std::ptr::null_mut(),
            h_process: std::ptr::null_mut(),
        };
        let t0 = Instant::now();
        let ok = unsafe { ShellExecuteExW(&mut sei) };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("ff run --elevate: UAC elevation failed: {}", e));
        }
        // wait with timeout
        let mut timed_out = false;
        if sei.h_process.is_null() {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err("ff run --elevate: no process handle".to_string());
        }
        loop {
            let r = unsafe { WaitForSingleObject(sei.h_process, 50) };
            if r == 0 { break; }
            if timeout > 0.0 && t0.elapsed().as_secs_f64() > timeout { timed_out = true; break; }
        }
        let mut code: u32 = 0;
        if !timed_out {
            unsafe { GetExitCodeProcess(sei.h_process, &mut code); }
        }
        unsafe { CloseHandle(sei.h_process); }
        let outb = std::fs::read(&out_f).unwrap_or_default();
        let errb = std::fs::read(&err_f).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&tmp);
        let ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
        let exit = if timed_out { 124 } else {
            // the elevated cmd's exit code is also echoed into code.txt
            std::fs::read_to_string(&code_f).ok().and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(code as i32)
        };
        let r = RunOut { exit, stdout: outb, stderr: errb, ms, timed_out, truncated: false };
        super::emit_run(a, cx, &r)
    }
}
