//! Playing a game: which file to start, how to start the console's emulator with it, where Eden
//! is, and what a finished session adds to the game's play data. Starting the program and
//! waiting for it is `Library::play`; this module is the part with no side effects.
use crate::config::Emulator;
use crate::userdata::PlayInfo;
use std::ffi::OsStr;
use std::path::Path;

/// Sessions shorter than this aren't counted: a launch that crashed or was closed at once.
pub const MIN_SESSION_SECS: u64 = 60;

/// One of the game's files, as far as choosing what to play needs it.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: String,
    pub name: String,
    pub ext: String,
    /// the id read from inside the file (Switch title id), if probed
    pub probe_id: Option<String>,
}

/// The file to start, or why there's none.
pub fn choose_file(system: &str, emu: &Emulator, files: &[Candidate]) -> Result<String, String> {
    if files.is_empty() { return Err("No files for this game".into()); }
    let ext = |f: &Candidate| f.ext.trim_start_matches('.').to_lowercase();
    let opens: Vec<String> = emu.exts.iter().map(|e| e.trim().trim_start_matches('.').to_lowercase()).filter(|e| !e.is_empty()).collect();
    // "any type" still means a type the emulator can start: not an archive this console's games
    // must be unpacked from (a Switch .rar); naming the type yourself allows it
    let fits: Vec<&Candidate> = files.iter().filter(|f| if opens.is_empty() { crate::dupes::readiness_of(system, &ext(f), &f.path) < 8 } else { opens.contains(&ext(f)) }).collect();
    if fits.is_empty() {
        // archives this console's games must be unpacked from (a Switch .rar); a .zip of NES
        // games is the normal format, and the emulator just isn't set to open it
        if files.iter().all(|f| crate::dupes::readiness_of(system, &ext(f), &f.path) >= 8) { return Err("Only in an archive".into()); }
        let mut kinds: Vec<String> = files.iter().map(ext).collect();
        kinds.sort();
        kinds.dedup();
        return Err(format!("{} doesn't open .{}", emulator_name(emu), kinds.join(", .")));
    }
    let base: Vec<&Candidate> = if system == "switch" {
        fits.into_iter().filter(|f| crate::util::file_role(system, &f.name, f.probe_id.as_deref()).0 == "game").collect()
    } else { fits };
    base.into_iter()
        .min_by_key(|f| (crate::dupes::readiness_of(system, &ext(f), &f.path), f.name.clone()))
        .map(|f| f.path.clone())
        .ok_or_else(|| "Only an update or DLC, no base game".into())
}

/// The emulator's arguments with the file in place of `{file}`, the file staying one argument
/// whatever is in its name. Without `{file}` the file goes last.
pub fn build_args(emu: &Emulator, file: &str) -> Result<Vec<String>, String> {
    let words = split_words(&emu.args).ok_or("The emulator's arguments have an unclosed quote")?;
    let placed = words.iter().any(|w| w.contains("{file}"));
    let mut out: Vec<String> = words.into_iter().map(|w| w.replace("{file}", file)).collect();
    if !placed { out.push(file.to_string()); }
    Ok(out)
}

/// Leading `NAME=value` words of the arguments are settings for the emulator's environment, the
/// way a desktop launcher's `env NAME=value program` gives them. Returns (settings, arguments).
pub fn take_env(args: Vec<String>) -> (Vec<(String, String)>, Vec<String>) {
    let is_name = |n: &str| n.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut env = Vec::new();
    let mut rest = args.into_iter().peekable();
    while let Some((k, v)) = rest.peek().and_then(|w| w.split_once('=')).filter(|(k, _)| is_name(k)).map(|(k, v)| (k.to_string(), v.to_string())) {
        env.push((k, v));
        rest.next();
    }
    (env, rest.collect())
}

/// The `NAME=value` settings an Eden desktop launcher (`Exec=env NAME=value …eden…`) starts it
/// with, so Index starts it the same way.
fn eden_launcher_env(home: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(home.join(".local/share/applications")) else { return vec![] };
    let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "desktop")).collect();
    files.sort();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let Some(exec) = text.lines().find_map(|l| l.strip_prefix("Exec=")) else { continue };
        let Some(words) = split_words(exec) else { continue };
        if words.first().map(String::as_str) != Some("env") { continue; }
        let (env, rest) = take_env(words[1..].to_vec());
        let is_eden = rest.first().is_some_and(|p| p.rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase().starts_with("eden"));
        if is_eden && !env.is_empty() { return env.into_iter().map(|(k, v)| format!("{k}={v}")).collect(); }
    }
    vec![]
}


/// Split arguments at spaces, keeping "double" or 'single' quoted parts together. Backslashes
/// are ordinary characters, so Windows paths survive (shell escaping isn't needed: no shell runs
/// them). None for an unclosed quote.
fn split_words(s: &str) -> Option<Vec<String>> {
    let (mut out, mut cur, mut started, mut quote) = (Vec::new(), String::new(), false, None::<char>);
    for ch in s.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => { quote = Some(ch); started = true; }
            None if ch.is_whitespace() => { if started { out.push(std::mem::take(&mut cur)); started = false; } }
            None => { cur.push(ch); started = true; }
        }
    }
    if quote.is_some() { return None; }
    if started { out.push(cur); }
    Some(out)
}

/// What to call the emulator in messages: "Eden" for `…/Eden-Linux-v0.2.1-amd64.AppImage` or
/// `flatpak run dev.eden_emu.eden`.
pub fn emulator_name(emu: &Emulator) -> String {
    let raw = if Path::new(&emu.program).file_name().is_some_and(|n| n == "flatpak") {
        let words = split_words(&emu.args).unwrap_or_default();
        let app = words.iter().skip_while(|w| *w != "run").skip(1).find(|w| !w.starts_with('-')).cloned().unwrap_or_default();
        app.rsplit('.').next().unwrap_or_default().to_string()
    } else {
        let file = emu.program.rsplit(['/', '\\']).next().unwrap_or_default();
        file.split(['-', '.', '_', ' ']).next().unwrap_or_default().to_string()
    };
    let mut c = raw.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => "The emulator".into(),
    }
}

/// Eden on this PC, set up to start games straight away: an AppImage under ~/Applications,
/// else `eden` on the PATH, else the Flatpak.
pub fn find_eden(home: &Path, path_var: Option<&OsStr>) -> Option<Emulator> {
    let launcher = eden_launcher_env(home);
    let quote = |w: &String| if w.contains(char::is_whitespace) { format!("\"{w}\"") } else { w.clone() };
    let settings: String = launcher.iter().map(|w| format!("{} ", quote(w))).collect();
    let eden_args = &format!("{settings}-f -g {{file}}");
    let exts = || ["nsp", "xci", "nsz", "xcz"].iter().map(|e| e.to_string()).collect::<Vec<_>>();
    let found = |program: String, args: String| Some(Emulator { program, args, exts: exts() });
    // an AppImage under ~/Applications (a few folders deep); the shortest name is usually the
    // link to the latest version
    let mut images = Vec::new();
    fn walk(dir: &Path, depth: u32, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_dir() { if depth > 0 { walk(&p, depth - 1, out); } }
            else if name.starts_with("eden") && name.ends_with(".appimage") { out.push(p); }
        }
    }
    walk(&home.join("Applications"), 2, &mut images);
    images.sort_by_key(|p| (p.as_os_str().len(), p.clone()));
    if let Some(p) = images.into_iter().next() { return found(p.to_string_lossy().into_owned(), eden_args.clone()); }
    // on the PATH
    if let Some(pv) = path_var {
        let exe = if cfg!(windows) { "eden.exe" } else { "eden" };
        if let Some(p) = std::env::split_paths(pv).map(|d| d.join(exe)).find(|p| p.is_file()) {
            return found(p.to_string_lossy().into_owned(), eden_args.clone());
        }
    }
    // the Flatpak, for this user or the whole system
    let app = "dev.eden_emu.eden";
    if [home.join(".local/share/flatpak/app").join(app), Path::new("/var/lib/flatpak/app").join(app)].iter().any(|p| p.is_dir()) {
        let inside: String = launcher.iter().map(|w| format!("{} ", quote(&format!("--env={w}")))).collect();
        return found("flatpak".into(), format!("run {inside}{app} -f -g {{file}}"));
    }
    None
}

/// The folders holding a Switch game's update and DLC files, for Eden's "External content"
/// list. Eden loads those at startup only from the .nsp and .xci files right inside each listed
/// folder; files in game folders it only finds while its game list scans, which a direct start
/// (`-g`) doesn't wait for, so the game would run without them.
pub fn eden_content_dirs(files: &[Candidate]) -> Vec<String> {
    let mut dirs: Vec<String> = files.iter()
        .filter(|f| matches!(f.ext.to_lowercase().as_str(), "nsp" | "xci"))
        .filter(|f| crate::util::file_role("switch", &f.name, f.probe_id.as_deref()).0 != "game")
        .filter_map(|f| Path::new(&f.path).parent().map(|d| d.to_string_lossy().into_owned()))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Eden's settings file for this emulator: a portable one in `user/config` beside the program,
/// the Flatpak's, or the usual one. None when there's none yet (Eden hasn't run).
pub fn eden_config_file(emu: &Emulator) -> Option<std::path::PathBuf> {
    let program = Path::new(emu.program.trim());
    let mut c = Vec::new();
    if let Some(dir) = program.parent().filter(|d| !d.as_os_str().is_empty()) { c.push(dir.join("user/config/qt-config.ini")); }
    if let Some(b) = directories::BaseDirs::new() {
        if program.file_name().is_some_and(|n| n == "flatpak") { c.push(b.home_dir().join(".var/app/dev.eden_emu.eden/config/eden/qt-config.ini")); }
        c.push(b.config_dir().join("eden/qt-config.ini"));
        c.push(b.config_dir().join("eden/config/qt-config.ini"));
    }
    c.into_iter().find(|p| p.is_file())
}

const EXT_DIRS: &str = "Paths\\external_content_dirs\\";

/// Eden's settings (`qt-config.ini`) with `dirs` added to its External content list, or None
/// when they're all there already or the file isn't laid out as expected. Everything else in
/// the file stays as it is.
pub fn add_external_content_dirs(ini: &str, dirs: &[String]) -> Option<String> {
    let mut lines: Vec<String> = ini.split_inclusive('\n').map(String::from).collect();
    if lines.last().is_some_and(|l| !l.ends_with('\n')) { lines.last_mut().unwrap().push('\n'); }
    let start = lines.iter().position(|l| l.trim() == "[UI]")? + 1;
    let end = lines[start..].iter().position(|l| l.trim_start().starts_with('[')).map_or(lines.len(), |i| start + i);
    let (mut size_at, mut size, mut have) = (None, 0usize, Vec::new());
    for (i, l) in lines.iter().enumerate().take(end).skip(start) {
        let Some((k, v)) = l.trim_end_matches(['\r', '\n']).split_once('=') else { continue };
        let Some(rest) = k.trim().strip_prefix(EXT_DIRS) else { continue };
        if rest == "size" { size_at = Some(i); size = size.max(v.trim().parse().unwrap_or(0)); }
        else if let Some(n) = rest.strip_suffix("\\path").and_then(|n| n.parse::<usize>().ok()) { size = size.max(n); have.extend(eden_ini_path(&read_ini_string(v))); }
    }
    let mut add: Vec<String> = Vec::new();
    for d in dirs.iter().filter_map(|d| eden_ini_path(d)) { if !have.contains(&d) && !add.contains(&d) { add.push(d); } }
    if add.is_empty() { return None; }
    let new: Vec<String> = add.iter().enumerate().map(|(i, d)| format!("{EXT_DIRS}{}\\path=\"{d}\"\n", size + i + 1)).collect();
    let size_line = format!("{EXT_DIRS}size={}\n", size + add.len());
    match size_at {
        Some(i) => { lines[i] = size_line; lines.splice(i + 1..i + 1, new); }
        None => {
            // before the blank lines that end the section
            let mut at = end;
            while at > start && lines[at - 1].trim().is_empty() { at -= 1; }
            lines.splice(at..at, std::iter::once(size_line).chain(new));
        }
    }
    Some(lines.concat())
}

/// A path as Eden writes it to its settings (`Config::AdjustOutputString`): forward slashes, no
/// doubled ones except a network path's leading two, in quotes. Eden's reader just drops every
/// `"`, so a path containing one can't be stored: None.
fn eden_ini_path(p: &str) -> Option<String> {
    if p.contains('"') { return None; }
    let p = p.replace('\\', "/");
    let unc = p.starts_with("//");
    let mut out = String::new();
    for ch in p.chars() { if !(ch == '/' && out.ends_with('/')) { out.push(ch); } }
    if unc { out.insert(0, '/'); }
    Some(out)
}

/// A string value as Eden reads it: every `"` dropped.
fn read_ini_string(v: &str) -> String { v.trim().replace('"', "") }

/// The hours a counted session adds: its length to the nearest tenth, at least 0.1.
pub fn session_hours(secs: u64) -> f64 { ((secs as f64 / 3600.0) * 10.0).round().max(1.0) / 10.0 }

/// `find_eden` for this PC's home folder and PATH.
pub fn find_eden_here() -> Option<Emulator> {
    let home = directories::BaseDirs::new()?.home_dir().to_path_buf();
    find_eden(&home, std::env::var_os("PATH").as_deref())
}

/// Changes to the environment a program started from inside an AppImage should get: the
/// AppImage's own variables removed (None) and its folders taken out of path lists, so the
/// emulator sees the desktop's environment, not Index's bundled GTK. Empty outside an AppImage.
pub fn appimage_env_fixes(env: &[(String, String)]) -> Vec<(String, Option<String>)> {
    let Some(appdir) = env.iter().find(|(k, _)| k == "APPDIR").map(|(_, v)| v.trim_end_matches('/').to_string()).filter(|d| !d.is_empty()) else { return vec![] };
    // this AppImage's folder, or any AppImage's: after Restart to update, the Index before this
    // one left its folders in the environment too
    let inside = |v: &str| v == appdir || v.starts_with(&format!("{appdir}/")) || v.split('/').any(|c| c.starts_with(".mount_"));
    let mut out = Vec::new();
    for (k, v) in env {
        // the AppImage runtime's own, and the theme its GTK hook forces
        if matches!(k.as_str(), "APPDIR" | "APPIMAGE" | "ARGV0" | "OWD" | "GTK_THEME") { out.push((k.clone(), None)); continue; }
        // path lists: drop the AppImage's folders, and repeats they leave behind
        if v.contains(':') && v.split(':').any(inside) {
            let mut kept: Vec<&str> = Vec::new();
            for part in v.split(':').filter(|p| !p.is_empty() && !inside(p)) { if !kept.contains(&part) { kept.push(part); } }
            out.push((k.clone(), if kept.is_empty() { None } else { Some(kept.join(":")) }));
        } else if inside(v) {
            out.push((k.clone(), None));
        }
    }
    out
}

/// The play data after a session of `secs` seconds; None when it's too short to count. Hours
/// only go up; an empty status becomes "playing" and an empty start date `today`.
pub fn add_session(old: PlayInfo, secs: u64, today: &str) -> Option<PlayInfo> {
    if secs < MIN_SESSION_SECS { return None; }
    let added = session_hours(secs);
    let mut p = old;
    p.hours = Some(((p.hours.unwrap_or(0.0) + added) * 10.0).round() / 10.0);
    if p.started.is_none() { p.started = Some(today.to_string()); }
    if p.status.is_none() { p.status = Some("playing".into()); }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eden() -> Emulator {
        Emulator { program: "/x/Eden.AppImage".into(), args: "-f -g {file}".into(), exts: vec!["nsp".into(), "xci".into(), "nsz".into(), "xcz".into()] }
    }
    fn c(name: &str) -> Candidate {
        Candidate { path: format!("/lib/{name}"), name: name.into(), ext: crate::util::ext_of(name).to_lowercase(), probe_id: None }
    }

    #[test]
    fn args_keep_the_file_as_one_argument() {
        let f = "/mnt/nas/Switch/Pokémon [0100ABCD00010000][v0] (Rock 'n' Roll) \"x\".nsp";
        assert_eq!(build_args(&eden(), f).unwrap(), vec!["-f", "-g", f]);
        let e = Emulator { args: "--game={file} \"a b\"".into(), ..eden() };
        assert_eq!(build_args(&e, f).unwrap(), vec![format!("--game={f}"), "a b".into()]);
        let e = Emulator { args: "-f".into(), ..eden() };
        assert_eq!(build_args(&e, f).unwrap(), vec!["-f", f]);
        let e = Emulator { args: "".into(), ..eden() };
        assert_eq!(build_args(&e, f).unwrap(), vec![f]);
        assert!(build_args(&Emulator { args: "\"open".into(), ..eden() }, f).is_err());
    }

    #[test]
    fn picks_the_base_game_in_the_best_format() {
        let files = [c("G [0100ABCD00010800][v65536].nsp"), c("G [0100ABCD00010000][v0].nsz"), c("G [0100ABCD00010000][v0].nsp"), c("G [0100ABCD00011001][v0].nsp")];
        assert_eq!(choose_file("switch", &eden(), &files).unwrap(), "/lib/G [0100ABCD00010000][v0].nsp");
        // the id read from inside the file wins over the name
        let mut x = c("G.nsp");
        x.probe_id = Some("0100ABCD00010800".into());
        assert_eq!(choose_file("switch", &eden(), &[x, c("G.xcz")]).unwrap(), "/lib/G.xcz");
    }

    #[test]
    fn says_why_nothing_is_playable() {
        assert_eq!(choose_file("switch", &eden(), &[]).unwrap_err(), "No files for this game");
        assert_eq!(choose_file("switch", &eden(), &[c("G.rar"), c("G.zip")]).unwrap_err(), "Only in an archive");
        assert_eq!(choose_file("switch", &eden(), &[c("G [0100ABCD00010800][v1].nsp")]).unwrap_err(), "Only an update or DLC, no base game");
        let only_xci = Emulator { exts: vec!["xci".into()], ..eden() };
        assert_eq!(choose_file("switch", &only_xci, &[c("G.nsp"), c("G.NSZ")]).unwrap_err(), "Eden doesn't open .nsp, .nsz");
    }

    #[test]
    fn empty_exts_means_any_type_and_extensions_ignore_case() {
        let any = Emulator { program: "/x/ppsspp".into(), args: "{file}".into(), exts: vec![] };
        assert_eq!(choose_file("psp", &any, &[c("G.iso"), c("G.cso")]).unwrap(), "/lib/G.cso");
        let dotted = Emulator { exts: vec![".ISO".into()], ..any };
        assert_eq!(choose_file("psp", &dotted, &[c("G.cso"), c("G.iso")]).unwrap(), "/lib/G.iso");
    }

    #[test]
    fn any_type_still_skips_archives_that_must_be_unpacked() {
        let any = Emulator { exts: vec![], ..eden() };
        assert_eq!(choose_file("switch", &any, &[c("G [0100ABCD00010000][v0].rar")]).unwrap_err(), "Only in an archive");
        assert_eq!(choose_file("switch", &any, &[c("G [0100ABCD00010000][v0].rar"), c("G [0100ABCD00010000][v0].nsp")]).unwrap(), "/lib/G [0100ABCD00010000][v0].nsp");
        // listing an archive type yourself still allows it
        let rar = Emulator { exts: vec!["rar".into()], ..eden() };
        assert_eq!(choose_file("switch", &rar, &[c("G [0100ABCD00010000][v0].rar")]).unwrap(), "/lib/G [0100ABCD00010000][v0].rar");
        // a NES .zip is a normal format, not an archive to unpack
        let nes = Emulator { program: "/x/mesen".into(), args: "{file}".into(), exts: vec![] };
        assert_eq!(choose_file("nes", &nes, &[c("Z.zip")]).unwrap(), "/lib/Z.zip");
    }

    #[test]
    fn backslashes_in_arguments_are_kept() {
        let e = Emulator { program: "C:\\RetroArch\\retroarch.exe".into(), args: "-L C:\\RetroArch\\cores\\nestopia_libretro.dll \"C:\\My Games\\{file}\" -f".into(), exts: vec![] };
        assert_eq!(build_args(&e, "Z.nes").unwrap(), vec!["-L", "C:\\RetroArch\\cores\\nestopia_libretro.dll", "C:\\My Games\\Z.nes", "-f"]);
        let e = Emulator { args: "--title 'Two Words' {file}".into(), ..eden() };
        assert_eq!(build_args(&e, "x").unwrap(), vec!["--title", "Two Words", "x"]);
    }

    #[test]
    fn an_appimage_does_not_pass_its_own_environment_on() {
        let v = |k: &str, x: &str| (k.to_string(), x.to_string());
        let env = vec![
            v("APPDIR", "/tmp/.mount_IndexX"), v("APPIMAGE", "/home/u/Applications/Index.AppImage"), v("ARGV0", "Index"), v("OWD", "/home/u"),
            v("GTK_PATH", "/tmp/.mount_IndexX//usr/lib/gtk-3.0"), v("GIO_MODULE_DIR", "/tmp/.mount_IndexX//usr/lib/gio/modules"),
            v("GTK_THEME", "Adwaita:dark"), v("XDG_DATA_DIRS", "/tmp/.mount_IndexX/usr/share:/usr/share:/usr/local/share:/usr/share"),
            v("HOME", "/home/u"), v("PATH", "/usr/bin:/bin"),
            // left over from the Index that restarted into this one (Restart to update)
            v("LD_LIBRARY_PATH", "/tmp/.mount_IndexOld/usr/lib/:/tmp/.mount_IndexX/usr/lib/"),
            v("PYTHONPATH", "/tmp/.mount_IndexOld/usr/share/pyshared/"),
            v("QT_PLUGIN_PATH", "/tmp/.mount_IndexOld/usr/lib/qt5/plugins/:/usr/lib/qt6/plugins"),
        ];
        let mut fixes = appimage_env_fixes(&env);
        fixes.sort();
        assert_eq!(fixes, vec![
            ("APPDIR".to_string(), None), ("APPIMAGE".into(), None), ("ARGV0".into(), None),
            ("GIO_MODULE_DIR".into(), None), ("GTK_PATH".into(), None), ("GTK_THEME".into(), None),
            ("LD_LIBRARY_PATH".into(), None), ("OWD".into(), None), ("PYTHONPATH".into(), None),
            ("QT_PLUGIN_PATH".into(), Some("/usr/lib/qt6/plugins".into())),
            ("XDG_DATA_DIRS".into(), Some("/usr/share:/usr/local/share".into())),
        ]);
        // not inside an AppImage: nothing changes
        assert!(appimage_env_fixes(&[v("HOME", "/home/u"), v("GTK_THEME", "Breeze")]).is_empty());
    }

    #[test]
    fn leading_settings_in_the_arguments_become_the_environment() {
        let w = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let (env, args) = take_env(w(&["SDL_X=1", "A_b2=two words", "-f", "-g", "K=V.nsp"]));
        assert_eq!(env, vec![("SDL_X".to_string(), "1".to_string()), ("A_b2".into(), "two words".into())]);
        assert_eq!(args, w(&["-f", "-g", "K=V.nsp"]), "only leading ones; the rest stay arguments");
        let (env, args) = take_env(w(&["C:\\a=b", "=x", "1A=x", "-x"]));
        assert!(env.is_empty());
        assert_eq!(args.len(), 4);
    }

    #[test]
    fn eden_gets_the_folders_holding_a_games_update_and_dlc() {
        let c = |path: &str, id: &str| Candidate { path: path.into(), name: path.rsplit('/').next().unwrap().into(), ext: path.rsplit('.').next().unwrap().into(), probe_id: Some(id.into()) };
        let files = vec![
            c("/lib/Game [0100ABCD00010000]/Game [0100ABCD00010000][v0].nsp", "0100ABCD00010000"),
            c("/lib/Game [0100ABCD00010000]/Game [0100ABCD00010800][v65536].nsp", "0100ABCD00010800"),
            c("/lib/Game [0100ABCD00010000]/Game [0100ABCD00011001][v0].nsp", "0100ABCD00011001"),
            c("/lib/Updates/Game [0100ABCD00010800][v131072].XCI", "0100ABCD00010800"),
            c("/lib/Other/Game [0100ABCD00011002][v0].nsz", "0100ABCD00011002"),
        ];
        // Eden reads .nsp and .xci there, and only the files right inside each folder
        assert_eq!(eden_content_dirs(&files), vec!["/lib/Game [0100ABCD00010000]", "/lib/Updates"]);
        assert!(eden_content_dirs(&files[..1]).is_empty(), "a base game alone needs nothing");
    }

    #[test]
    fn adds_folders_to_edens_external_content_list_once() {
        let ini = "[Controls]\nx=1\n\n[UI]\nPaths\\gamedirs\\size=1\nPaths\\external_content_dirs\\size=0\nPaths\\gamedirs\\1\\path=SDMC\n\n[Debugging]\ny=2\n";
        let a = "/mnt/s/Trails in the Sky [01002C9022770000]";
        let out = add_external_content_dirs(ini, &[a.to_string()]).unwrap();
        assert!(out.contains("Paths\\external_content_dirs\\size=1\n"));
        assert!(out.contains(&format!("Paths\\external_content_dirs\\1\\path=\"{a}\"\n")));
        assert!(out.starts_with("[Controls]\nx=1\n") && out.ends_with("[Debugging]\ny=2\n"), "the rest is left alone");
        let (ui, rest) = out.split_once("[Debugging]").unwrap();
        assert!(ui.contains("external_content_dirs\\1\\path") && !rest.contains("external"), "inside [UI]");
        // already there (as Eden itself writes it, unquoted): no change
        assert_eq!(add_external_content_dirs(&out, &[a.to_string()]), None);
        let eden_wrote = "[UI]\nPaths\\external_content_dirs\\1\\path=/x/A\nPaths\\external_content_dirs\\size=1\n";
        assert_eq!(add_external_content_dirs(eden_wrote, &["/x/A".to_string()]), None);
        // a second goes after the first, written as Eden writes paths; one with a " can't be stored
        let b = r"C:\Games\Pokémon Let's Go, Pikachu";
        let out = add_external_content_dirs(eden_wrote, &[b.to_string(), "/x/A".into(), r#"/x/"Q""#.into()]).unwrap();
        assert!(out.contains("Paths\\external_content_dirs\\size=2\n"), "{out}");
        assert!(out.contains(r#"Paths\external_content_dirs\2\path="C:/Games/Pokémon Let's Go, Pikachu""#), "{out}");
        assert_eq!(add_external_content_dirs(&out, &[b.to_string()]), None, "the same folder, however it's spelled");
        assert_eq!(eden_ini_path(r"\\nas\share\\Games"), Some("//nas/share/Games".into()));
        assert_eq!(read_ini_string(r#""/a b/c""#), "/a b/c");
        // no [UI] section: not a file we understand, left alone
        assert_eq!(add_external_content_dirs("[Controls]\nx=1\n", &[a.to_string()]), None);
        assert_eq!(add_external_content_dirs(ini, &[]), None);
    }

    #[test]
    fn names_the_emulator() {
        assert_eq!(emulator_name(&Emulator { program: "flatpak".into(), args: "run --env=SDL_X=1 dev.eden_emu.eden -g {file}".into(), ..eden() }), "Eden");
        assert_eq!(emulator_name(&Emulator { program: "/a/Eden-Linux-v0.2.1-amd64.AppImage".into(), ..eden() }), "Eden");
        assert_eq!(emulator_name(&eden()), "Eden");
        assert_eq!(emulator_name(&Emulator { program: "flatpak".into(), args: "run dev.eden_emu.eden -g {file}".into(), ..eden() }), "Eden");
        assert_eq!(emulator_name(&Emulator { program: "C:\\Emu\\ppsspp.exe".into(), ..eden() }), "Ppsspp");
        assert_eq!(emulator_name(&Emulator::default()), "The emulator");
    }

    #[cfg(unix)]
    #[test]
    fn finds_eden_in_applications_then_path_then_flatpak() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let path_var = std::ffi::OsString::from(bin.path());
        assert_eq!(find_eden(home.path(), Some(&path_var)), None);
        // the Flatpak
        std::fs::create_dir_all(home.path().join(".local/share/flatpak/app/dev.eden_emu.eden")).unwrap();
        let f = find_eden(home.path(), Some(&path_var)).unwrap();
        assert_eq!((f.program.as_str(), f.args.as_str()), ("flatpak", "run dev.eden_emu.eden -f -g {file}"));
        assert_eq!(f.exts, vec!["nsp", "xci", "nsz", "xcz"]);
        // on the PATH beats the Flatpak
        let e = bin.path().join("eden");
        std::fs::write(&e, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&e, std::fs::Permissions::from_mode(0o755)).unwrap();
        let f = find_eden(home.path(), Some(&path_var)).unwrap();
        assert_eq!((f.program.as_str(), f.args.as_str()), (e.to_str().unwrap(), "-f -g {file}"));
        // an AppImage in ~/Applications beats both; the short name (a link to the latest) first
        let apps = home.path().join("Applications/Eden");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("Eden-Linux-v0.2.1-amd64-gcc-standard.AppImage"), "x").unwrap();
        std::fs::write(apps.join("Eden.AppImage"), "x").unwrap();
        std::fs::write(apps.join("eden.txt"), "x").unwrap();
        let f = find_eden(home.path(), Some(&path_var)).unwrap();
        assert_eq!(f.program, apps.join("Eden.AppImage").to_str().unwrap());
        assert_eq!(f.exts, vec!["nsp", "xci", "nsz", "xcz"]);
    }

    #[test]
    fn eden_keeps_the_settings_its_desktop_launcher_starts_it_with() {
        let home = tempfile::tempdir().unwrap();
        let apps = home.path().join("Applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("Eden.AppImage"), "x").unwrap();
        let menu = home.path().join(".local/share/applications");
        std::fs::create_dir_all(&menu).unwrap();
        std::fs::write(menu.join("other.desktop"), "[Desktop Entry]\nExec=env FOO=1 /usr/bin/gimp %f\n").unwrap();
        std::fs::write(menu.join("dev.eden_emu.eden.desktop"),
            "[Desktop Entry]\nName=Eden\nTryExec=x\nExec=env SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD=1 /home/u/Applications/Eden/Eden.AppImage %f\n").unwrap();
        let f = find_eden(home.path(), None).unwrap();
        assert_eq!(f.args, "SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD=1 -f -g {file}");
        // the Flatpak gets them inside its sandbox
        std::fs::remove_file(apps.join("Eden.AppImage")).unwrap();
        std::fs::create_dir_all(home.path().join(".local/share/flatpak/app/dev.eden_emu.eden")).unwrap();
        let f = find_eden(home.path(), None).unwrap();
        assert_eq!(f.args, "run --env=SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD=1 dev.eden_emu.eden -f -g {file}");
    }

    #[test]
    fn sessions_add_hours_and_never_override_your_status() {
        let p = |status: Option<&str>, hours: Option<f64>| PlayInfo { status: status.map(Into::into), hours, ..Default::default() };
        assert_eq!(add_session(p(None, None), 59, "2026-12-12"), None);
        let n = add_session(p(None, None), 60, "2026-12-12").unwrap();
        assert_eq!((n.status.as_deref(), n.hours, n.started.as_deref()), (Some("playing"), Some(0.1), Some("2026-12-12")));
        let n = add_session(p(Some("finished"), Some(12.3)), 42 * 60, "2026-12-12").unwrap();
        assert_eq!((n.status.as_deref(), n.hours), (Some("finished"), Some(13.0)));
        let old = PlayInfo { started: Some("2025-01-01".into()), score: Some(9), notes: Some("good".into()), favorite: true, ..p(Some("want"), Some(1.0)) };
        let n = add_session(old, 3600, "2026-12-12").unwrap();
        assert_eq!((n.status.as_deref(), n.started.as_deref(), n.score, n.hours, n.notes.as_deref(), n.favorite), (Some("want"), Some("2025-01-01"), Some(9), Some(2.0), Some("good"), true));
        // long sessions keep their tenths; the total never drifts below what it was
        assert_eq!(add_session(p(None, Some(0.3)), 2 * 3600 + 25 * 60, "x").unwrap().hours, Some(2.7));
    }
}
