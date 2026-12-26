use slactlib::{
    ipc::{Client, Session},
    policy::{Mode, Planner},
    process::{classify, Process},
};

fn proc(pid: u32, name: &str, steam: Option<&str>) -> Process {
    Process {
        pid,
        start: 1,
        name: name.into(),
        executable: steam.map(|_| format!("/home/user/Steam/steamapps/common/{name}/{name}")),
        steam: steam.map(str::to_owned),
        steam_game: None,
        scope: steam.map_or_else(String::new, |id| {
            format!("0::/user.slice/app-steam-app{id}-1234.scope")
        }),
    }
}

#[test]
fn priorities_and_exit_delay() {
    let mut p = Planner::default();
    let game = proc(1, "game", Some("123"));
    let work = proc(2, "editor", None);
    assert_eq!(
        classify(&[game.clone(), work.clone()], &[], &["editor".into()], true),
        Mode::Game
    );
    assert_eq!(p.update(0, Mode::Game), Mode::Game);
    assert_eq!(p.update(2, Mode::Work), Mode::Game);
    assert_eq!(p.update(4, Mode::Work), Mode::Work);
    assert_eq!(p.update(8, Mode::Desktop), Mode::Work);
    assert_eq!(p.update(13, Mode::Desktop), Mode::Desktop);
}

#[test]
fn helpers_are_not_games_and_manual_names_work() {
    assert_eq!(
        classify(&[proc(1, "wineserver", Some("123"))], &[], &[], false),
        Mode::Desktop
    );
    assert_eq!(
        classify(&[proc(2, "custom", None)], &["custom".into()], &[], false),
        Mode::Game
    );
}

#[test]
fn refuses_ambiguous_auto_switch() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
    };
    let path = std::env::temp_dir().join(format!(
        "lact-t001-red-{}-{}.sock",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let mut r = BufReader::new(s);
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        assert!(line.contains("list_profiles"));
        r.get_mut().write_all(b"{\"status\":\"ok\",\"data\":{\"profiles\":{},\"auto_switch\":false,\"current_profile\":null}}\n").unwrap();
    });
    let mut c = Client::connect(&path).unwrap();
    assert!(Session::acquire(&mut c, "GAME", "unused").is_err());
    server.join().unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn multiple_games_keep_game_until_last_exit() {
    let a = proc(10, "first", Some("100"));
    let b = proc(11, "second", Some("200"));
    let w = proc(12, "editor", None);
    let work = vec!["editor".into()];
    let mut planner = Planner::default();
    assert_eq!(
        planner.update(0, classify(&[a, b.clone(), w.clone()], &[], &work, true)),
        Mode::Game
    );
    assert_eq!(
        planner.update(4, classify(&[b, w.clone()], &[], &work, true)),
        Mode::Game
    );
    assert_eq!(
        planner.update(6, classify(std::slice::from_ref(&w), &[], &work, true)),
        Mode::Game
    );
    assert_eq!(
        planner.update(8, classify(&[w], &[], &work, true)),
        Mode::Work
    );
    assert_eq!(planner.update(12, Mode::Desktop), Mode::Work);
    assert_eq!(planner.update(14, Mode::Game), Mode::Game);
    assert_eq!(planner.update(15, Mode::Desktop), Mode::Game);
    assert_eq!(planner.update(17, Mode::Desktop), Mode::Desktop);
}
