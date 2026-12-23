use std::time::{Duration, Instant};

use crate::notifications::apps::{Entry, Index};

use super::*;

const SAMPLE_FIXTURE: &str = r#"{
  "ev": "sample",
  "t": 12345.67,
  "dt": 2.001,
  "ncpu": 16,
  "cpu": 0.1842,
  "cores": [0.25, 0.1, 0.0, 0.5],
  "procCount": 312,
  "groupCount": 48,
  "mem": {
    "total": 34359738368,
    "used": 14123456000,
    "available": 20236282368,
    "apps": 8589934592,
    "shared": 1073741824,
    "gpu": 536870912,
    "gpuPool": 268435456,
    "kernel": 1610612736,
    "zram": 402653184,
    "cache": 1641207296,
    "swapTotal": 17179869184,
    "swapUsed": 1207959552
  },
  "gpu": {
    "busy": 0.23,
    "gtt": 536870912,
    "gttTotal": 17179869184,
    "vram": 268435456,
    "vramTotal": 536870912
  },
  "temps": [
    {"id": "cpu", "label": "CPU", "temp": 56.4},
    {"id": "gpu", "label": "GPU", "temp": 49.0},
    {"id": "ssd", "label": "SSD", "temp": 38.5}
  ],
  "fans": [
    {"label": "Fan", "rpm": 2800}
  ],
  "power": {
    "soc": 14.32,
    "battery": null,
    "batteryStatus": "Full"
  },
  "clocks": {
    "cpuAvg": 3150,
    "cpuMax": 5100,
    "gpu": 1100
  },
  "load": [1.42, 1.18, 0.95],
  "psi": {
    "memorySome": 0.12,
    "memoryFull": 0.01,
    "cpuSome": 1.35
  },
  "full": true,
  "alive": ["4200:998877"],
  "watchV": 3,
  "unknownFutureField": {"nested": [1, 2, 3]},
  "groups": [
    {
      "key": "4200:998877",
      "pids": [4200, 4201, 4202],
      "count": 3,
      "threads": 42,
      "cpu": 0.0925,
      "mem": 1073741824,
      "ram": 939524096,
      "swap": 4194304,
      "gpuMem": 134217728,
      "gpuVram": 67108864,
      "gpu": 0.12,
      "name": "Google Chrome",
      "kind": "app",
      "appId": "google-chrome",
      "unit": "app-google\\x2dchrome-4200.scope",
      "host": 0,
      "rootPid": 4200,
      "rootName": "",
      "killable": true,
      "protected": false,
      "reason": "",
      "names": "catatonit nacl_helper",
      "extraUnknownGroupField": true,
      "procs": [
        {
          "pid": 4200,
          "start": 998877,
          "name": "Google Chrome",
          "comm": "chrome",
          "cpu": 0.05,
          "mem": 600000000,
          "swap": 0,
          "gpu": 0.02,
          "gpuMem": 64000000,
          "threads": 24,
          "state": "S",
          "mine": true,
          "protected": false
        },
        {
          "pid": 4201,
          "start": 998899,
          "name": "GPU process",
          "comm": "chrome",
          "cpu": 0.0425,
          "mem": 473741824,
          "swap": 4194304,
          "gpu": 0.1,
          "gpuMem": 70217728,
          "threads": 18,
          "state": "R",
          "mine": true,
          "protected": false
        }
      ]
    },
    {
      "key": "5100:112233",
      "pids": [5100],
      "count": 1,
      "threads": 8,
      "cpu": 0.03,
      "mem": 200000000,
      "ram": 200000000,
      "swap": 0,
      "gpuMem": 0,
      "gpuVram": 0,
      "gpu": 0.0,
      "name": "claude",
      "kind": "job",
      "appId": "",
      "unit": "app-kitty-5000.scope",
      "host": 5000,
      "rootPid": 5100,
      "rootName": "node",
      "killable": true,
      "protected": false,
      "reason": "",
      "names": "",
      "procs": []
    },
    {
      "key": "kernel",
      "pids": [],
      "count": 120,
      "threads": 120,
      "cpu": 0.002,
      "mem": 0,
      "ram": 0,
      "swap": 0,
      "gpuMem": 0,
      "gpuVram": 0,
      "gpu": 0.0,
      "name": "Kernel",
      "kind": "kernel",
      "appId": "",
      "unit": "",
      "host": 0,
      "rootPid": 0,
      "rootName": "",
      "killable": false,
      "protected": true,
      "reason": "Kernel threads",
      "names": "",
      "procs": []
    }
  ]
}"#;

#[test]
fn parses_recorded_sample_line() {
    let incoming: Incoming = serde_json::from_str(SAMPLE_FIXTURE).expect("valid sample fixture");
    let Incoming::Sample { snapshot, alive, watch_v } = incoming else {
        panic!("expected Sample variant");
    };

    assert_eq!(alive, vec!["4200:998877"]);
    assert_eq!(watch_v, 3);
    assert_eq!(snapshot.t, 12345.67);
    assert_eq!(snapshot.dt, 2.001);
    assert_eq!(snapshot.ncpu, 16);
    assert_eq!(snapshot.cpu, 0.1842);
    assert_eq!(snapshot.cores, vec![0.25, 0.1, 0.0, 0.5]);
    assert_eq!(snapshot.proc_count, 312);
    assert_eq!(snapshot.group_count, 48);
    assert!(snapshot.full);

    assert_eq!(snapshot.mem.total, 34_359_738_368);
    assert_eq!(snapshot.mem.gpu_pool, 268_435_456);
    assert_eq!(snapshot.mem.swap_total, 17_179_869_184);
    assert_eq!(snapshot.mem.swap_used, 1_207_959_552);
    assert_eq!(snapshot.mem.zram, 402_653_184);

    assert_eq!(snapshot.gpu.busy, Some(0.23));
    assert_eq!(snapshot.gpu.gtt, 536_870_912);
    assert_eq!(snapshot.gpu.gtt_total, 17_179_869_184);
    assert_eq!(snapshot.gpu.vram, 268_435_456);
    assert_eq!(snapshot.gpu.vram_total, 536_870_912);

    assert_eq!(snapshot.temps.len(), 3);
    assert_eq!(snapshot.temps[0].id, "cpu");
    assert_eq!(snapshot.temps[0].temp, 56.4);
    assert_eq!(snapshot.fans, vec![Fan { label: "Fan".into(), rpm: 2800 }]);

    assert_eq!(snapshot.power.soc, Some(14.32));
    assert_eq!(snapshot.power.battery, None);
    assert_eq!(snapshot.power.battery_status, "Full");

    assert_eq!(snapshot.clocks, Clocks { cpu_avg: 3150, cpu_max: 5100, gpu: 1100 });
    assert_eq!(snapshot.load, vec![1.42, 1.18, 0.95]);
    assert_eq!(snapshot.psi.memory_some, 0.12);
    assert_eq!(snapshot.psi.memory_full, 0.01);
    assert_eq!(snapshot.psi.cpu_some, 1.35);

    assert_eq!(snapshot.groups.len(), 3);
    let chrome = &snapshot.groups[0];
    assert_eq!(chrome.key, "4200:998877");
    assert_eq!(chrome.kind, GroupKind::App);
    assert_eq!(chrome.app_id, "google-chrome");
    assert_eq!(chrome.pids, vec![4200, 4201, 4202]);
    assert_eq!(chrome.gpu_mem, 134_217_728);
    assert_eq!(chrome.gpu_vram, 67_108_864);
    assert_eq!(chrome.names, "catatonit nacl_helper");
    assert!(chrome.killable);
    assert!(!chrome.protected);
    assert_eq!(chrome.procs.len(), 2);
    assert_eq!(chrome.procs[1].name, "GPU process");
    assert_eq!(chrome.procs[1].key(), "p:4201:998899");
    assert_eq!(chrome.procs[1].gpu_mem, 70_217_728);

    let job = &snapshot.groups[1];
    assert_eq!(job.kind, GroupKind::Job);
    assert_eq!(job.host, 5000);
    assert_eq!(job.root_name, "node");

    let kernel = &snapshot.groups[2];
    assert_eq!(kernel.kind, GroupKind::Kernel);
    assert!(!kernel.killable);
    assert!(kernel.protected);
    assert_eq!(kernel.reason, "Kernel threads");

    // Snapshot also deserializes directly from the same JSON line.
    let direct: Snapshot = serde_json::from_str(SAMPLE_FIXTURE).expect("direct Snapshot parse");
    assert_eq!(direct, snapshot);
}

#[test]
fn distinguishes_absent_gpu_busy_from_zero() {
    let no_gpu: Snapshot = serde_json::from_str(r#"{"gpu":{},"power":{}}"#).unwrap();
    assert_eq!(no_gpu.gpu.busy, None);
    assert_eq!(no_gpu.power.soc, None);

    let idle_gpu: Snapshot = serde_json::from_str(r#"{"gpu":{"busy":0.0},"power":{"soc":0.0}}"#).unwrap();
    assert_eq!(idle_gpu.gpu.busy, Some(0.0));
    assert_eq!(idle_gpu.power.soc, Some(0.0));
}

#[test]
fn next_step_escalates_close_term_kill() {
    let mut tracker = EndingTracker::new();
    let app = Group {
        key: "100:5000".into(),
        name: "Firefox".into(),
        kind: GroupKind::App,
        pids: vec![100, 101],
        killable: true,
        ..Default::default()
    };
    let wins = vec![Window { address: "0xabc1".into(), pid: 100, class: "firefox".into(), title: "Mozilla".into() }];

    // App with own windows starts with Close.
    assert_eq!(next_step(tracker.ending(), &app, &wins), Some(Step::Close));
    // Same app without windows starts directly with Term.
    assert_eq!(next_step(tracker.ending(), &app, &[]), Some(Step::Term));

    // Step 1: Close windows -> in flight (None).
    let out = tracker.mark_close(app.key.clone(), "Firefox".into(), 10_000);
    assert!(out.restart_recheck);
    assert!(out.ending_changed);
    assert_eq!(out.ops, vec![StdinOp::Watch { v: 1, targets: vec![(100, 5000)] }]);
    assert_eq!(next_step(tracker.ending(), &app, &wins), None);

    // Still alive at exactly 4000 ms: NOT stuck yet (strict > 4000).
    let out = tracker.reconcile(vec!["100:5000".into()], 1, 14_000);
    assert!(!out.ending_changed);
    assert_eq!(next_step(tracker.ending(), &app, &wins), None);

    // Still alive at 4001 ms: marked stuck -> next step escalates Close -> Term.
    let out = tracker.reconcile(vec!["100:5000".into()], 1, 14_001);
    assert!(out.ending_changed);
    assert!(tracker.ending()[&app.key].stuck);
    assert_eq!(tracker.ending()[&app.key].v, 1);
    assert_eq!(next_step(tracker.ending(), &app, &wins), Some(Step::Term));

    // Step 2: Term -> in flight (None).
    let out = tracker.request_group(app.key.clone(), "Firefox".into(), false, 15_000);
    assert_eq!(
        out.ops,
        vec![
            StdinOp::Watch { v: 3, targets: vec![(100, 5000)] },
            StdinOp::SignalGroup { id: 1, sig: "TERM", group: "100:5000".into() },
        ]
    );
    assert_eq!(next_step(tracker.ending(), &app, &wins), None);

    // Signal delivered.
    let out = tracker.answered(&SignalReply { id: 1, sent: vec![100], ..Default::default() });
    assert!(!out.ending_changed);
    assert!(out.events.is_empty());

    // Still alive > 4 s after Term -> stuck -> escalates Term -> Kill.
    let out = tracker.reconcile(vec!["100:5000".into()], 3, 19_001);
    assert!(out.ending_changed);
    assert_eq!(next_step(tracker.ending(), &app, &wins), Some(Step::Kill));

    // Step 3: Kill -> in flight (None); if still stuck after 4 s -> stays Kill.
    let out = tracker.request_group(app.key.clone(), "Firefox".into(), true, 20_000);
    assert_eq!(
        out.ops,
        vec![
            StdinOp::Watch { v: 5, targets: vec![(100, 5000)] },
            StdinOp::SignalGroup { id: 2, sig: "KILL", group: "100:5000".into() },
        ]
    );
    assert_eq!(next_step(tracker.ending(), &app, &wins), None);
    tracker.answered(&SignalReply { id: 2, sent: vec![100, 101], ..Default::default() });
    tracker.reconcile(vec!["100:5000".into()], 5, 24_001);
    assert_eq!(next_step(tracker.ending(), &app, &wins), Some(Step::Kill));
}

#[test]
fn job_does_not_close_host_terminal_window() {
    let job = Group {
        key: "5100:112233".into(),
        name: "claude".into(),
        kind: GroupKind::Job,
        host: 5000,
        pids: vec![5100],
        killable: true,
        ..Default::default()
    };
    let wins = vec![Window { address: "0x1".into(), pid: 5000, class: "kitty".into(), title: "Claude Code".into() }];
    // windows_of finds the host terminal (for title / "Show window"),
    // but own_windows is empty so next_step goes straight to Term.
    assert_eq!(windows_of(&job, &wins).len(), 1);
    assert!(own_windows(&job, &wins).is_empty());
    assert_eq!(next_step(&Default::default(), &job, &wins), Some(Step::Term));
}

#[test]
fn reconcile_respects_watch_version_and_pending_requests() {
    let mut tracker = EndingTracker::new();
    let proc_item = Proc { pid: 777, start: 88888, name: "Renderer".into(), mine: true, ..Default::default() };

    let out = tracker.request_process(&proc_item, false, 1_000);
    assert_eq!(out.ops.len(), 2);
    assert_eq!(out.ops[0], StdinOp::Watch { v: 1, targets: vec![(777, 88888)] });
    assert_eq!(out.ops[1], StdinOp::SignalTargets { id: 1, sig: "TERM", targets: vec![(777, 88888)] });
    assert_eq!(next_process_step(tracker.ending(), &proc_item), None);

    // Stale sample (watchV = 0 < entry.v = 1) with empty alive MUST NOT declare it ended or stuck.
    let out = tracker.reconcile(vec![], 0, 99_000);
    assert!(!out.ending_changed);
    assert!(out.events.is_empty());
    assert!(tracker.ending().contains_key("p:777:88888"));

    // Fresh watchV = 1 with empty alive while signal request 1 is STILL pending MUST NOT emit Ended yet.
    let out = tracker.reconcile(vec![], 1, 2_000);
    assert!(!out.ending_changed);
    assert!(out.events.is_empty());
    assert!(tracker.ending().contains_key("p:777:88888"));

    // Reply arrives saying signal was sent (clears pending).
    let out = tracker.answered(&SignalReply { id: 1, sent: vec![777], ..Default::default() });
    assert!(!out.ending_changed);
    assert_eq!(tracker.pending_count(), 0);

    // Next sample with watchV = 1 and target still alive at 5001 ms -> stuck!
    let out = tracker.reconcile(vec!["777:88888".into()], 1, 5_001);
    assert!(out.ending_changed);
    assert_eq!(next_process_step(tracker.ending(), &proc_item), Some(Step::Kill));

    // Next sample with watchV = 2 and target absent from alive -> Ended!
    let out = tracker.reconcile(vec![], 2, 5_500);
    assert!(out.ending_changed);
    assert!(tracker.ending().is_empty());
    assert_eq!(out.ops, vec![StdinOp::Watch { v: 3, targets: vec![] }]);
    assert_eq!(out.events, vec![Event::Ended { key: "p:777:88888".into(), name: "Renderer".into() }]);
}

#[test]
fn reconcile_handles_mixed_watch_versions() {
    let mut tracker = EndingTracker::new();
    tracker.mark_close("10:100".into(), "First".into(), 1_000); // v = 1
    tracker.mark_close("20:200".into(), "Second".into(), 1_500); // v = 2

    // Sample with watchV = 1: First is reconciled (gone -> Ended), Second (v = 2) is skipped.
    let out = tracker.reconcile(vec![], 1, 2_000);
    assert!(out.ending_changed);
    assert_eq!(out.events, vec![Event::Ended { key: "10:100".into(), name: "First".into() }]);
    assert!(tracker.ending().contains_key("20:200"));
    assert_eq!(tracker.ending()["20:200"].v, 2);
    assert_eq!(out.ops, vec![StdinOp::Watch { v: 3, targets: vec![(20, 200)] }]);

    // Sample with watchV = 2 now reconciles Second (its entry.v remained 2).
    let out = tracker.reconcile(vec![], 2, 2_500);
    assert_eq!(out.events, vec![Event::Ended { key: "20:200".into(), name: "Second".into() }]);
    assert!(tracker.ending().is_empty());
}

#[test]
fn answered_maps_gone_and_refusal_reasons() {
    let mut tracker = EndingTracker::new();

    // Unknown id is ignored.
    let out = tracker.answered(&SignalReply { id: 999, gone: vec![1], ..Default::default() });
    assert!(out.events.is_empty());
    assert!(!out.ending_changed);

    // Already gone (no denied/protected) -> Ended.
    tracker.request_group("1:10".into(), "GoneApp".into(), false, 100);
    let out = tracker.answered(&SignalReply { id: 1, gone: vec![1], ..Default::default() });
    assert_eq!(out.events, vec![Event::Ended { key: "1:10".into(), name: "GoneApp".into() }]);
    assert!(tracker.ending().is_empty());

    // Protected wins over denied/gone.
    tracker.request_group("2:20".into(), "Hyprland".into(), false, 100);
    let out = tracker.answered(&SignalReply { id: 2, gone: vec![2], denied: vec![2], protected: vec![2], ..Default::default() });
    assert_eq!(
        out.events,
        vec![Event::Refused { key: "2:20".into(), name: "Hyprland".into(), why: "It keeps your session running".into() }]
    );

    // Denied (another user).
    tracker.request_group("3:30".into(), "RootSvc".into(), false, 100);
    let out = tracker.answered(&SignalReply { id: 3, denied: vec![3], ..Default::default() });
    assert_eq!(
        out.events,
        vec![Event::Refused { key: "3:30".into(), name: "RootSvc".into(), why: "It belongs to another user".into() }]
    );

    // Failed with OS error string.
    tracker.request_group("4:40".into(), "Weird".into(), false, 100);
    let out = tracker.answered(&SignalReply {
        id: 4,
        failed: vec![SignalFailure { pid: 4, error: "ESRCH".into() }],
        ..Default::default()
    });
    assert_eq!(out.events, vec![Event::Refused { key: "4:40".into(), name: "Weird".into(), why: "ESRCH".into() }]);

    // Empty reply -> fallback message.
    tracker.request_group("5:50".into(), "Silent".into(), false, 100);
    let out = tracker.answered(&SignalReply { id: 5, ..Default::default() });
    assert_eq!(
        out.events,
        vec![Event::Refused { key: "5:50".into(), name: "Silent".into(), why: "It could not be signalled".into() }]
    );
}

#[test]
fn window_app_id_and_display_name_helpers() {
    let chrome_tab = Window {
        address: "0x1".into(),
        pid: 4200,
        class: "Jira - Sprint Board".into(),
        title: "Docs - Google Chrome (Work)".into(),
    };
    let chrome_nested = Window {
        address: "0x2".into(),
        pid: 4200,
        class: "weird".into(),
        title: "Docs - Google Chrome (Work (Personal))".into(),
    };
    let chrome_empty_paren = Window {
        address: "0x3".into(),
        pid: 4201,
        class: "custom-app".into(),
        title: "Docs - Google Chrome ()".into(),
    };
    let pwa = Window {
        address: "0x4".into(),
        pid: 4300,
        class: "chrome-web.whatsapp.com__-Default".into(),
        title: "WhatsApp".into(),
    };

    assert_eq!(window_app_id(&chrome_tab), "google-chrome");
    assert_eq!(window_app_id(&chrome_nested), "google-chrome");
    assert_eq!(window_app_id(&chrome_empty_paren), "custom-app");
    assert_eq!(window_app_id(&pwa), "chrome-web.whatsapp.com__-Default");

    let index = Index::from_entries(vec![
        Entry {
            id: "google-chrome".into(),
            name: "Google Chrome".into(),
            startup_class: "google-chrome".into(),
            ..Default::default()
        },
        Entry {
            id: "obsidian".into(),
            name: "Obsidian Notes".into(),
            startup_class: "obsidian".into(),
            ..Default::default()
        },
    ]);

    let chrome_group = Group {
        key: "4200:1".into(),
        name: "chrome".into(),
        kind: GroupKind::App,
        pids: vec![4200],
        ..Default::default()
    };
    assert_eq!(app_id_of(&chrome_group, &[chrome_tab.clone()]), "google-chrome");
    assert_eq!(display_name_with(&chrome_group, &[chrome_tab], &index), "Google Chrome");

    // No windows: falls back to systemd/uwsm app scope `app_id`.
    let obsidian = Group {
        key: "4400:1".into(),
        name: "electron".into(),
        kind: GroupKind::App,
        app_id: "obsidian".into(),
        pids: vec![4400],
        ..Default::default()
    };
    assert_eq!(app_id_of(&obsidian, &[]), "obsidian");
    assert_eq!(display_name_with(&obsidian, &[], &index), "Obsidian Notes");

    // Non-app/terminal kinds never look up desktop entries.
    let svc = Group {
        key: "900:1".into(),
        name: "pipewire".into(),
        kind: GroupKind::Service,
        app_id: "obsidian".into(),
        ..Default::default()
    };
    assert_eq!(app_id_of(&svc, &[]), "");
    assert_eq!(display_name_with(&svc, &[], &index), "pipewire");
}

#[test]
fn address_normalization_rejects_injection() {
    assert_eq!(normalize_address("0x55a1b2"), Some("0x55a1b2".into()));
    assert_eq!(normalize_address("55a1b2"), Some("0x55a1b2".into()));
    assert_eq!(normalize_address("0XABCD"), Some("0xABCD".into()));
    assert_eq!(normalize_address(""), None);
    assert_eq!(normalize_address("0x0"), None);
    assert_eq!(normalize_address("0"), None);
    assert_eq!(normalize_address("0x123\"}); os.execute('id') --"), None);
}

#[test]
fn bench_home_detection_matches_qml() {
    assert!(is_bench_home("/home/u/dev/home", "/run/user/1000"));
    assert!(is_bench_home("/home/u/dev/home/", "/run/user/1000"));
    assert!(is_bench_home("/tmp/bench-123", "/run/user/1000"));
    assert!(is_bench_home("/run/user/1000/bench", "/run/user/1000"));
    assert!(!is_bench_home("/home/user", "/run/user/1000"));
}

fn write_temp_script(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lume-procmon-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

#[tokio::test]
async fn subprocess_lifecycle_ops_and_clean_shutdown() {
    let script = write_temp_script(
        "mock_ok.py",
        r#"import json, sys
print(json.dumps({
    "ev": "sample", "t": 1.0, "dt": 0.4, "ncpu": 4, "cpu": 0.25, "cores": [0.25, 0.25, 0.25, 0.25],
    "procCount": 2, "groupCount": 1, "mem": {"total": 1024, "used": 512, "available": 512},
    "gpu": {}, "temps": [], "fans": [], "power": {}, "clocks": {}, "load": [0.5], "psi": {},
    "full": False, "alive": [], "watchV": 0,
    "groups": [{"key": "42:100", "name": "demo", "kind": "app", "pids": [42], "count": 1, "threads": 1, "killable": True}]
}), flush=True)
watch_v = 0
alive = []
full = False
for line in sys.stdin:
    req = json.loads(line)
    op = req.get("op")
    if op == "watch":
        watch_v = req["v"]
        alive = [f"{p}:{s}" for p, s in req.get("targets", [])]
    elif op == "full":
        full = bool(req.get("value"))
    elif op == "signal":
        print(json.dumps({"ev": "signal", "id": req["id"], "sig": req["sig"], "sent": [42], "gone": [], "denied": [], "protected": [], "failed": [], "dry": True}), flush=True)
        alive = []
        print(json.dumps({
            "ev": "sample", "t": 2.0, "dt": 1.0, "ncpu": 4, "cpu": 0.1, "cores": [0.1, 0.1, 0.1, 0.1],
            "procCount": 1, "groupCount": 0, "mem": {"total": 1024, "used": 256, "available": 768},
            "gpu": {}, "temps": [], "fans": [], "power": {}, "clocks": {}, "load": [0.2], "psi": {},
            "full": full, "alive": alive, "watchV": watch_v, "groups": []
        }), flush=True)
"#,
    );

    let handle = start(Options {
        interval_secs: 1.0,
        dry_run: true,
        only: String::new(),
        script: Some(script.clone()),
        want_full: false,
        initial: None,
        first_sample_timeout: Duration::from_secs(3),
    });
    let mut rx = handle.rx.clone();
    let mut events = handle.subscribe_events();

    tokio::time::timeout(Duration::from_secs(3), async {
        while !rx.borrow().ready {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("first sample arrived");

    let snap = handle.snapshot();
    assert!(snap.ready);
    assert!(snap.dry_run);
    assert_eq!(snap.groups.len(), 1);
    assert_eq!(snap.sample_seq, 1);
    assert!(snap.error.is_empty());

    handle.set_full(true);
    let group = snap.groups[0].clone();
    handle.end_group(&group, Step::Term, &[]);

    let ended = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match events.recv().await {
                Ok(Event::Ended { key, name }) => return (key, name),
                Ok(_) => continue,
                Err(e) => panic!("event stream failed: {e}"),
            }
        }
    })
    .await
    .expect("received Ended event");
    assert_eq!(ended, ("42:100".into(), "demo".into()));
    assert!(handle.snapshot().full);
    assert!(handle.snapshot().ending.is_empty());

    // Normal shutdown closes stdin so mock_ok.py exits immediately (well under 1 s) and preserves last sample.
    let t0 = Instant::now();
    handle.shutdown().await;
    assert!(t0.elapsed() < Duration::from_millis(800));
    assert!(rx.borrow().error.is_empty());
    assert!(rx.borrow().ready);

    let _ = std::fs::remove_file(script);
}

#[tokio::test]
async fn subprocess_crash_and_first_sample_timeout_report_errors() {
    // 1. Crash before first sample -> ERR_START.
    let crash_early = write_temp_script("crash_early.py", "import sys; sys.exit(1)\n");
    let handle = start(Options {
        dry_run: true,
        script: Some(crash_early.clone()),
        first_sample_timeout: Duration::from_secs(3),
        ..Options::default()
    });
    let mut rx = handle.rx.clone();
    tokio::time::timeout(Duration::from_secs(3), async {
        while rx.borrow().error.is_empty() {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("error reported");
    assert_eq!(rx.borrow().error, ERR_START);
    assert!(!rx.borrow().ready);
    handle.shutdown().await;
    let _ = std::fs::remove_file(crash_early);

    // 2. Crash after first sample -> ERR_STOPPED and cleared data.
    let crash_after = write_temp_script(
        "crash_after.py",
        r#"import json, sys
print(json.dumps({"ev": "sample", "cpu": 0.5, "procCount": 5, "groupCount": 2, "groups": []}), flush=True)
sys.exit(1)
"#,
    );
    let handle = start(Options {
        dry_run: true,
        script: Some(crash_after.clone()),
        first_sample_timeout: Duration::from_secs(3),
        ..Options::default()
    });
    let mut rx = handle.rx.clone();
    tokio::time::timeout(Duration::from_secs(3), async {
        while rx.borrow().error.is_empty() {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("crash error reported");
    assert_eq!(rx.borrow().error, ERR_STOPPED);
    assert!(!rx.borrow().ready);
    assert_eq!(rx.borrow().proc_count, 0);
    handle.shutdown().await;
    let _ = std::fs::remove_file(crash_after);

    // 3. Silent sampler hits first_sample_timeout -> ERR_START, then recovers if a sample lands.
    let silent = write_temp_script(
        "silent.py",
        r#"import json, sys, time
time.sleep(0.35)
print(json.dumps({"ev": "sample", "cpu": 0.1, "groups": []}), flush=True)
sys.stdin.read()
"#,
    );
    let handle = start(Options {
        dry_run: true,
        script: Some(silent.clone()),
        first_sample_timeout: Duration::from_millis(120),
        ..Options::default()
    });
    let mut rx = handle.rx.clone();
    tokio::time::timeout(Duration::from_secs(2), async {
        while rx.borrow().error.is_empty() {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("timeout error reported");
    assert_eq!(rx.borrow().error, ERR_START);

    // Sample arrives afterwards -> clears error and marks ready.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !rx.borrow().ready {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("recovered after late sample");
    assert!(rx.borrow().error.is_empty());
    handle.shutdown().await;
    let _ = std::fs::remove_file(silent);
}

#[tokio::test]
async fn subprocess_ignoring_stdin_eof_is_killed_after_grace() {
    let stubborn = write_temp_script(
        "stubborn.py",
        r#"import json, time
print(json.dumps({"ev": "sample", "cpu": 0.0, "groups": []}), flush=True)
time.sleep(30)
"#,
    );
    let handle = start(Options {
        dry_run: true,
        script: Some(stubborn.clone()),
        first_sample_timeout: Duration::from_secs(3),
        ..Options::default()
    });
    let mut rx = handle.rx.clone();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !rx.borrow().ready {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("sample ready");

    let t0 = Instant::now();
    tokio::time::timeout(Duration::from_secs(3), handle.shutdown())
        .await
        .expect("stubborn child killed within timeout");
    let elapsed = t0.elapsed();
    assert!(elapsed >= Duration::from_millis(900), "expected ~1s grace wait, got {elapsed:?}");
    assert!(elapsed < Duration::from_millis(2500), "kill took too long: {elapsed:?}");

    let _ = std::fs::remove_file(stubborn);
}

#[tokio::test]
async fn close_step_falls_back_to_term_and_end_process_enforces_guards() {
    let script = write_temp_script(
        "mock_ops.py",
        r#"import json, sys
print(json.dumps({"ev": "sample", "cpu": 0.1, "groups": []}), flush=True)
ops = []
for line in sys.stdin:
    req = json.loads(line)
    ops.append(req)
    op = req.get("op")
    if op == "signal":
        print(json.dumps({
            "ev": "signal", "id": req["id"], "sig": req["sig"],
            "sent": [], "gone": [1], "denied": [], "protected": [], "failed": [], "dry": True
        }), flush=True)
    elif op == "sample":
        print(json.dumps({
            "ev": "sample", "cpu": 0.2, "groups": [],
            "procCount": len(ops)
        }), flush=True)
"#,
    );

    let handle = start(Options {
        interval_secs: 2.0,
        dry_run: true,
        script: Some(script.clone()),
        first_sample_timeout: Duration::from_secs(3),
        ..Options::default()
    });
    let mut rx = handle.rx.clone();
    let mut events = handle.subscribe_events();

    tokio::time::timeout(Duration::from_secs(3), async {
        while !rx.borrow().ready {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("ready");

    // 1. Step::Close with NO own windows falls back to Step::Term signal.
    let no_win_group = Group {
        key: "200:1000".into(),
        name: "headless".into(),
        kind: GroupKind::App,
        pids: vec![200],
        killable: true,
        ..Default::default()
    };
    handle.end_group(&no_win_group, Step::Close, &[]);
    let ev = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(Event::Ended { key, name }) = events.recv().await {
                return (key, name);
            }
        }
    })
    .await
    .expect("fallback TERM produced Ended");
    assert_eq!(ev, ("200:1000".into(), "headless".into()));

    // 2. Step::Close WITH an own window in dry-run marks EndingSig::Close without sending signal.
    let win_group = Group {
        key: "201:1001".into(),
        name: "guiapp".into(),
        kind: GroupKind::App,
        pids: vec![201],
        killable: true,
        ..Default::default()
    };
    let wins = vec![Window { address: "0xdead".into(), pid: 201, class: "gui".into(), title: "Gui".into() }];
    handle.end_group(&win_group, Step::Close, &wins);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !rx.borrow().ending.contains_key("201:1001") {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("Close marked in ending");
    assert_eq!(rx.borrow().ending["201:1001"].sig, EndingSig::Close);

    // 3. Guards on end_process: protected, foreign, or unkillable group are ignored.
    let locked_group = Group { key: "300:1".into(), killable: false, ..Default::default() };
    let protected_proc = Proc { pid: 301, start: 1, name: "p".into(), mine: true, protected: true, ..Default::default() };
    let foreign_proc = Proc { pid: 302, start: 1, name: "f".into(), mine: false, protected: false, ..Default::default() };
    let ok_proc = Proc { pid: 303, start: 99, name: "worker".into(), mine: true, protected: false, ..Default::default() };
    handle.end_process(&protected_proc, false, &no_win_group);
    handle.end_process(&foreign_proc, false, &no_win_group);
    handle.end_process(&ok_proc, false, &locked_group);

    // 4. Valid end_process + set_interval + sample_now all go through stdin.
    handle.set_interval(1.0);
    handle.end_process(&ok_proc, true, &no_win_group);
    let ev = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(Event::Ended { key, name }) = events.recv().await {
                return (key, name);
            }
        }
    })
    .await
    .expect("valid end_process produced Ended");
    assert_eq!(ev, ("p:303:99".into(), "worker".into()));

    let prev_seq = rx.borrow().sample_seq;
    handle.sample_now();
    tokio::time::timeout(Duration::from_secs(2), async {
        while rx.borrow().sample_seq == prev_seq {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("sample_now triggered sample");
    // procCount echoes the count of stdin ops received (watch+signal for 200, watch for 201,
    // interval, watch+signal+watch for p:303, sample — none for the 3 guarded end_process calls).
    assert!(rx.borrow().proc_count >= 6);

    handle.shutdown().await;
    let _ = std::fs::remove_file(script);
}

#[test]
fn pause_is_one_line_each_way() {
    assert_eq!(StdinOp::Pause(true).to_json_line(), "{\"op\":\"pause\",\"value\":true}\n");
    assert_eq!(StdinOp::Pause(false).to_json_line(), "{\"op\":\"pause\",\"value\":false}\n");
}

#[test]
fn on_lume_comp_an_app_is_asked_to_close_its_windows_first() {
    let wm: lume_wm::WmState = serde_json::from_str(
        r#"{"windows": [
            {"id": "win-7", "app_id": "org.x.App", "title": "Draft", "pid": 4242},
            {"id": "win-8", "app_id": "old", "title": "a compositor that tells no pid"},
            {"id": "win-9", "app_id": "odd", "title": "no process has it", "pid": 2147483648}
        ]}"#,
    )
    .unwrap();
    let windows = windows_from_wm(wm);
    assert_eq!(windows, [Window { address: "win-7".into(), pid: 4242, class: "org.x.App".into(), title: "Draft".into() }]);
    let app = Group { key: "4242:1".into(), pids: vec![4242], kind: GroupKind::App, ..Default::default() };
    assert_eq!(next_step(&Default::default(), &app, &windows), Some(Step::Close));
    let other = Group { key: "9:1".into(), pids: vec![9], ..app };
    assert_eq!(next_step(&Default::default(), &other, &windows), Some(Step::Term));
}

/// This crate's folder. Asked for when it runs, never `env!`: worktrees that share a target
/// directory share this test too, and it would run the scripts of the one it was compiled in.
fn here() -> String {
    std::env::var("CARGO_MANIFEST_DIR").expect("run by cargo")
}

/// The sampler itself (`scripts/procmon.py`), on this machine's /proc.
#[tokio::test]
async fn paused_the_sampler_says_nothing_and_back_it_starts_from_now() {
    let handle = start(Options {
        interval_secs: 0.5,
        dry_run: true,
        only: String::new(),
        script: Some(PathBuf::from(format!("{}/../../scripts/procmon.py", here()))),
        want_full: false,
        initial: None,
        first_sample_timeout: Duration::from_secs(20),
    });
    let mut rx = handle.rx.clone();
    let mut sampled_past = async |seq: u64| {
        let wait = async {
            while !(rx.borrow().ready && rx.borrow().sample_seq > seq) {
                rx.changed().await.unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(20), wait).await.expect("a sample");
    };
    sampled_past(0).await;
    handle.set_paused(true);
    // One already on its way may still come.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let last = handle.snapshot().sample_seq;
    // Asked for one, too.
    handle.sample_now();
    let paused = Duration::from_millis(2500);
    tokio::time::sleep(paused).await;
    assert_eq!(handle.snapshot().sample_seq, last);
    handle.set_paused(false);
    sampled_past(last).await;
    let dt = handle.snapshot().dt;
    assert!(dt > 0.0 && dt < paused.as_secs_f64(), "the time paused is in the reading: {dt}");
}

#[tokio::test]
async fn paused_before_the_first_sample_is_no_failure_to_start() {
    let script = write_temp_script("mock_mute.py", "import sys\nfor line in sys.stdin: pass\n");
    let handle = start(Options {
        interval_secs: 1.0,
        dry_run: true,
        only: String::new(),
        script: Some(script),
        want_full: false,
        initial: None,
        first_sample_timeout: Duration::from_millis(300),
    });
    handle.set_paused(true);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(handle.snapshot().error.is_empty());
    // Back, it has the whole time again, and then it is one.
    handle.set_paused(false);
    let mut rx = handle.rx.clone();
    tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|s| s.error == ERR_START)).await.expect("an error").unwrap();
}

/// The bar, the desktop and the lock screen are not for ending, however their
/// units are named; what they opened is.
#[test]
fn the_pieces_of_the_session_are_never_ended() {
    let here = here();
    let out = std::process::Command::new("python3")
        .args(["-I", "-B", &format!("{here}/src/procmon/pieces_test.py"), &format!("{here}/../../scripts/procmon.py")])
        .output()
        .expect("python3");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}
