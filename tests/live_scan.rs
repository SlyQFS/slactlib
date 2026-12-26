use slactlib::{
    policy::Mode,
    process::{classify, scan},
};

#[test]
#[ignore = "read only live process diagnostic"]
fn report_live_steam_candidates() {
    let processes = scan().expect("Не удалось прочитать /proc");
    let games: Vec<_> = processes
        .iter()
        .filter(|p| classify(std::slice::from_ref(*p), &[], &[], true) == Mode::Game)
        .map(|p| (p.pid, p.name.as_str()))
        .collect();
    println!(
        "Прочитано процессов: {}; кандидаты GAME: {:?}",
        processes.len(),
        games
    );
}
