use slactlib::config::{self, Lock, Settings};
use std::os::unix::fs::PermissionsExt;

#[test]
fn atomic_settings_and_single_instance() {
    let dir = std::env::temp_dir().join(format!(
        "lact-t001-config-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let lock = Lock::acquire(&dir).unwrap();
    assert!(Lock::acquire(&dir).is_err());
    let mut settings = Settings {
        games: vec!["example".into()],
        steam: true,
        ..Settings::default()
    };
    config::save(&dir, &settings).unwrap();
    settings.games.clear();
    config::save(&dir, &settings).unwrap();
    assert!(config::load(&dir).unwrap().games.is_empty());
    assert_eq!(
        std::fs::metadata(dir.join("config.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    drop(lock);
    assert!(Lock::acquire(&dir).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}
