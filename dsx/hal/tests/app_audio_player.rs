//! The channel between the service and a process that plays the guest's sound as each app on
//! the host: the lists come as the guest changes them, and the volumes the user sets go back.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsx_hal::app_audio::{
    follow_service, serve_player, AppAudioHub, AppStream, AppVolumes, VolumeChange,
};
use dsx_transport::memory::pair;
use dsx_transport::{Connector, Listener};

const SOON: Duration = Duration::from_secs(10);

fn app_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
}

fn playing(stream: &str, package: &str, volume: f32) -> AppStream {
    AppStream {
        stream: stream.into(),
        package_name: package.into(),
        app_label: package.into(),
        volume,
        muted: false,
        icon: String::new(),
    }
}

#[test]
fn fr26_the_kernels_process_plays_each_app_as_the_guest_says_and_gives_back_the_users_volume() {
    let (mut listener, mut connector) = pair();
    let hub = Mutex::new(AppAudioHub::default());
    hub.lock()
        .unwrap()
        .apply(vec![playing("app 0", "com.example.music", 0.5)]);
    let (set_tx, set_rx) = channel::<VolumeChange>();
    let set_tx = Mutex::new(set_tx);
    let volumes = AppVolumes::new();
    // The player hears of each change of what an output plays, as the sound device would.
    let (heard_tx, heard_rx) = channel();
    let _listening = volumes.listen(move || {
        let _ = heard_tx.send(());
    });

    std::thread::scope(|scope| {
        let watch = hub.lock().unwrap().watch();
        let player = connector.connect(SOON).unwrap();
        let served = listener.accept(Some(SOON)).unwrap();
        scope.spawn(move || {
            serve_player(
                served,
                "service",
                watch,
                app_name,
                &|package: &str, label: &str| {
                    (package == "com.example.music").then(|| format!("{label}.exe,-1"))
                },
                &|change: &VolumeChange| {
                    let _ = set_tx.lock().unwrap().send(change.clone());
                },
                &|_: &str| {},
            )
        });
        let following = Arc::clone(&volumes);
        let follower = scope
            .spawn(move || follow_service(player, "kernel", &following, app_name, &|_: &str| {}));

        // The list the guest had when the player came.
        heard_rx.recv_timeout(SOON).unwrap();
        let music = volumes.app_of("app 0").0;
        assert_eq!(music.package_name, "com.example.music");
        // The service names its icon: the player may not read the programs the icons are in.
        assert_eq!(music.icon, "com.example.music.exe,-1");

        // A new list from the guest reaches it as it comes.
        hub.lock().unwrap().apply(vec![
            playing("app 0", "com.example.music", 0.5),
            playing("app 1", "com.example.video", 1.0),
        ]);
        while volumes.app_of("app 1").0.package_name != "com.example.video" {
            heard_rx.recv_timeout(SOON).unwrap();
        }
        // An app that has none is played without one.
        assert_eq!(volumes.app_of("app 1").0.icon, "");

        // The user turns an app down in the host's mixer: the guest is told.
        assert!(volumes.host_changed("app 1", 0.25, false));
        let change = set_rx.recv_timeout(SOON).unwrap();
        assert_eq!(change.package_name, "com.example.video");
        assert!((change.volume - 0.25).abs() < 0.001);

        // The guest's session over: the channel ends, and every output plays as one again.
        *hub.lock().unwrap() = AppAudioHub::default();
        follower.join().unwrap();
    });
    assert_eq!(volumes.app_of("app 1").0.package_name, "");
}
