//! Play: starting a game's emulator from the library, and what a session adds to its play data.
use lo_core::config::Emulator;
use lo_core::jobs::JobEvent;
use lo_core::library::{GameFilter, GameSort, Library, PlayCheck, SessionEnd};
use lo_core::userdata::PlayInfo;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;

const BASE: &str = "Nintendo - Switch/Pokémon [0100ABCD00010000][v0] (Rock 'n' Roll).nsp";
const UPDATE: &str = "Nintendo - Switch/Pokémon [0100ABCD00010800][v65536] (Rock 'n' Roll).nsp";

struct Lib { l: Arc<Library>, _home: tempfile::TempDir, root: tempfile::TempDir }

fn lib() -> Lib {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for p in [BASE, UPDATE, "Nintendo - NES/Zelda (USA).zip"] {
        let full = root.path().join(p);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, b"x").unwrap();
    }
    let l = Library::open_at(home.path(), Arc::new(|_e: JobEvent| {})).unwrap();
    let mut s = l.settings();
    s.library_roots = vec![root.path().to_path_buf()];
    l.save_settings(s).unwrap();
    l.scan(false);
    assert!(l.jobs.wait_idle(Duration::from_secs(20)));
    Lib { l, _home: home, root }
}

fn game(l: &Library, system: &str) -> i64 {
    let page = l.games(&GameFilter { system: Some(system.into()), ..Default::default() }, GameSort::Title, 0, 10).unwrap();
    assert_eq!(page.total, 1, "{system}: one game");
    page.rows[0].id
}

/// A stand-in emulator: writes its arguments one per line to `out`, then runs a moment.
#[cfg(unix)]
fn fake_emulator(dir: &Path, out: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("fake-emu.sh");
    std::fs::write(&p, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{o}'\npwd > '{o}.cwd'\nprintf '%s' \"$FAKE_SETTING\" > '{o}.env'\nsleep 0.4\n", o = out.display())).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn set_emulator(l: &Library, system: &str, e: Emulator) {
    let mut s = l.settings();
    s.emulators.insert(system.into(), e);
    l.save_settings(s).unwrap();
}

#[cfg(unix)]
fn with_fake(x: &Lib) -> (PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("args.txt");
    let prog = fake_emulator(dir.path(), &out);
    set_emulator(&x.l, "switch", Emulator { program: prog.to_string_lossy().into(), args: "-f -g {file}".into(), exts: vec!["nsp".into()] });
    (out, dir)
}

fn start(l: &Arc<Library>, id: i64) -> anyhow::Result<mpsc::Receiver<SessionEnd>> {
    let (tx, rx) = mpsc::channel();
    l.play(id, move |end| { let _ = tx.send(end); })?;
    Ok(rx)
}

#[cfg(unix)]
#[test]
fn play_check_reports_setup_ready_and_none() {
    let x = lib();
    let sw = game(&x.l, "switch");
    assert!(matches!(x.l.play_check(sw).unwrap(), PlayCheck::Setup));
    let (_out, _d) = with_fake(&x);
    let base = x.root.path().join(BASE).to_string_lossy().into_owned();
    match x.l.play_check(sw).unwrap() {
        PlayCheck::Ready { file, emulator } => { assert_eq!(file, base); assert_eq!(emulator, "Fake"); }
        other => panic!("{other:?}"),
    }
    set_emulator(&x.l, "nes", Emulator { program: "/x/fake-emu".into(), args: "{file}".into(), exts: vec!["nes".into()] });
    match x.l.play_check(game(&x.l, "nes")).unwrap() {
        PlayCheck::None { reason } => assert_eq!(reason, "Fake doesn't open .zip"),
        other => panic!("{other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn play_runs_the_emulator_with_the_file_as_one_argument() {
    let x = lib();
    let sw = game(&x.l, "switch");
    let (out, _d) = with_fake(&x);
    let rx = start(&x.l, sw).unwrap();
    let now = x.l.playing();
    assert_eq!(now.len(), 1);
    assert_eq!((now[0].game_id, now[0].emulator.as_str()), (sw, "Fake"));
    let end = rx.recv_timeout(Duration::from_secs(10)).expect("the session ends");
    let args: Vec<String> = std::fs::read_to_string(&out).unwrap().lines().map(String::from).collect();
    assert_eq!(args, vec!["-f".to_string(), "-g".into(), x.root.path().join(BASE).to_string_lossy().into()]);
    assert_eq!((end.game_id, end.added_hours, end.code), (sw, None, Some(0)));
    assert!(x.l.playing().is_empty());
    assert_eq!(x.l.game_detail(sw).unwrap().play, None, "under a minute: nothing recorded");
}

#[cfg(unix)]
#[test]
fn play_passes_settings_from_the_arguments_and_starts_in_the_home_folder() {
    let x = lib();
    let sw = game(&x.l, "switch");
    let (out, _d) = with_fake(&x);
    let mut emu = x.l.settings().emulators["switch"].clone();
    emu.args = "FAKE_SETTING=on -f -g {file}".into();
    set_emulator(&x.l, "switch", emu);
    let rx = start(&x.l, sw).unwrap();
    rx.recv_timeout(Duration::from_secs(10)).expect("the session ends");
    let args: Vec<String> = std::fs::read_to_string(&out).unwrap().lines().map(String::from).collect();
    assert_eq!(args, vec!["-f".to_string(), "-g".into(), x.root.path().join(BASE).to_string_lossy().into()]);
    assert_eq!(std::fs::read_to_string(out.with_extension("txt.env")).unwrap(), "on");
    let home = directories::BaseDirs::new().unwrap().home_dir().canonicalize().unwrap();
    let cwd = std::path::PathBuf::from(std::fs::read_to_string(out.with_extension("txt.cwd")).unwrap().trim()).canonicalize().unwrap();
    assert_eq!(cwd, home, "not wherever Index happens to be running from");
}

#[cfg(unix)]
#[test]
fn playing_in_eden_lists_the_games_folder_as_external_content() {
    let x = lib();
    let sw = game(&x.l, "switch");
    // a portable Eden: its settings sit in user/config next to the program
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("args.txt");
    let fake = fake_emulator(dir.path(), &out);
    let prog = dir.path().join("eden.sh");
    std::fs::rename(&fake, &prog).unwrap();
    let cfg = dir.path().join("user/config/qt-config.ini");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "[UI]\nPaths\\external_content_dirs\\size=0\n").unwrap();
    set_emulator(&x.l, "switch", Emulator { program: prog.to_string_lossy().into(), args: "-g {file}".into(), exts: vec!["nsp".into()] });
    let rx = start(&x.l, sw).unwrap();
    rx.recv_timeout(Duration::from_secs(10)).expect("the session ends");
    let folder = x.root.path().join(BASE).parent().unwrap().to_string_lossy().into_owned();
    let ini = std::fs::read_to_string(&cfg).unwrap();
    assert!(ini.contains("Paths\\external_content_dirs\\size=1\n"), "{ini}");
    assert!(ini.contains(&format!("Paths\\external_content_dirs\\1\\path=\"{folder}\"")), "{ini}");
}

#[cfg(unix)]
#[test]
fn the_same_game_cannot_run_twice() {
    let x = lib();
    let sw = game(&x.l, "switch");
    let (_out, _d) = with_fake(&x);
    let rx = start(&x.l, sw).unwrap();
    let err = start(&x.l, sw).err().expect("a second copy is refused").to_string();
    assert!(err.contains("already running"), "{err}");
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    // once it has closed it can be started again
    start(&x.l, sw).unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
}

#[cfg(unix)]
#[test]
fn an_unreachable_file_is_not_launched() {
    let x = lib();
    let sw = game(&x.l, "switch");
    let (out, _d) = with_fake(&x);
    let base = x.root.path().join(BASE);
    std::fs::remove_file(&base).unwrap();
    let err = start(&x.l, sw).err().expect("refused").to_string();
    assert_eq!(err, format!("Can't reach {} — is the share mounted?", base.display()));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!out.exists(), "the emulator never ran");
    assert!(x.l.playing().is_empty());
}

#[test]
fn a_missing_program_says_so() {
    let x = lib();
    let sw = game(&x.l, "switch");
    set_emulator(&x.l, "switch", Emulator { program: "/nope/Eden.AppImage".into(), args: "-g {file}".into(), exts: vec!["nsp".into()] });
    let err = start(&x.l, sw).err().expect("refused").to_string();
    assert!(err.contains("isn't at /nope/Eden.AppImage") && err.contains("Settings → Emulators"), "{err}");
    // a row with no program counts as not set up
    set_emulator(&x.l, "switch", Emulator::default());
    assert!(matches!(x.l.play_check(sw).unwrap(), PlayCheck::Setup));
    let err = start(&x.l, sw).err().expect("refused").to_string();
    assert!(err.contains("Settings → Emulators"), "{err}");
}

#[test]
fn record_session_reads_current_play() {
    let x = lib();
    let sw = game(&x.l, "switch");
    x.l.set_play(sw, PlayInfo { status: Some("finished".into()), score: Some(8), hours: Some(2.0), ..Default::default() }).unwrap();
    let p = x.l.record_session(sw, 1800).unwrap().unwrap();
    assert_eq!((p.status.as_deref(), p.score, p.hours), (Some("finished"), Some(8), Some(2.5)));
    assert_eq!(x.l.record_session(sw, 30).unwrap(), None);
    let now = x.l.game_detail(sw).unwrap().play.unwrap();
    assert_eq!((now.hours, now.score, now.status.as_deref()), (Some(2.5), Some(8), Some("finished")));
}

#[cfg(unix)]
#[test]
fn a_session_that_cannot_be_saved_says_so() {
    let x = lib();
    let sw = game(&x.l, "switch");
    let (_out, _d) = with_fake(&x);
    let rx = start(&x.l, sw).unwrap();
    // the game goes away while it runs (a rescan regrouped it, say)
    let db = x.l.db().unwrap();
    db.conn().execute("DELETE FROM files WHERE game_id=?1", [sw]).unwrap();
    db.conn().execute("DELETE FROM games WHERE id=?1", [sw]).unwrap();
    let end = rx.recv_timeout(Duration::from_secs(10)).expect("the session ends");
    assert_eq!(end.added_hours, None);
    assert!(end.error.as_deref().is_some_and(|e| !e.is_empty()), "{:?}", end.error);
    assert!(x.l.playing().is_empty());
}

#[test]
fn game_times_link_to_howlongtobeat_even_without_igdb() {
    let x = lib();
    let sw = game(&x.l, "switch");
    let t = x.l.game_times(sw).unwrap();
    assert_eq!(t.igdb, None, "no IGDB keys: nothing looked up");
    assert!(t.hltb_url.starts_with("https://howlongtobeat.com/?q=Pok%C3%A9mon"), "{}", t.hltb_url);
}
