//! Process-lifetime OS sleep and screen-lock subscriptions.
//! The OS callbacks only queue a lock; wallet code runs outside native event delivery.

use std::sync::{mpsc, Arc};

type Events = mpsc::SyncSender<()>;
type Failure = Arc<dyn Fn(String) + Send + Sync>;

/// Install once during app setup. `on_lock` clears signers and cancels pending approvals.
/// `on_failure` must clear all signers and pending approvals and exit if a listener dies.
/// Suspend notifications are best effort: they do not guarantee erasure before OS hibernation.
pub fn install(on_lock: Arc<dyn Fn() + Send + Sync>, on_failure: Failure) -> Result<(), String> {
    let (events, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("wallet-lifecycle-lock".into())
        .spawn(move || {
            while receiver.recv().is_ok() {
                on_lock();
            }
        })
        .map_err(|error| format!("Could not start wallet lifecycle handler: {error}"))?;
    platform::install(events, on_failure)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Events, Failure};
    use block2::RcBlock;
    use objc2_app_kit::{NSWorkspace, NSWorkspaceWillSleepNotification};
    use objc2_foundation::{NSDistributedNotificationCenter, NSNotification, NSString};
    use std::ptr::NonNull;

    pub fn install(events: Events, _on_failure: Failure) -> Result<(), String> {
        let lock = RcBlock::new(move |_: NonNull<NSNotification>| {
            let _ = events.try_send(());
        });
        let workspace = NSWorkspace::sharedWorkspace();
        // The observers deliberately live until process exit, like the app's wallet state.
        let sleep_observer = unsafe {
            workspace
                .notificationCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceWillSleepNotification),
                    None,
                    None,
                    &lock,
                )
        };
        std::mem::forget(sleep_observer);

        // macOS emits this distributed notification for the actual login screen lock.
        // The notification name is not a documented Apple API; verify it on supported macOS releases.
        let screen_observer = unsafe {
            NSDistributedNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(&NSString::from_str("com.apple.screenIsLocked")),
                    None,
                    None,
                    &lock,
                )
        };
        std::mem::forget(screen_observer);
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{Events, Failure};
    use std::{
        ptr::null_mut,
        sync::{mpsc, OnceLock},
    };
    use windows_sys::Win32::{
        Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::{
                WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
                NOTIFY_FOR_THIS_SESSION,
            },
        },
        UI::WindowsAndMessaging::*,
    };

    static EVENTS: OnceLock<Events> = OnceLock::new();

    unsafe extern "system" fn window_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if (message == WM_POWERBROADCAST && wparam == PBT_APMSUSPEND as usize)
            || (message == WM_WTSSESSION_CHANGE && wparam == WTS_SESSION_LOCK as usize)
        {
            if let Some(events) = EVENTS.get() {
                let _ = events.try_send(());
            }
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }

    pub fn install(events: Events, on_failure: Failure) -> Result<(), String> {
        EVENTS
            .set(events)
            .map_err(|_| "Wallet lifecycle hooks already installed".to_string())?;
        let (ready, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("wallet-windows-events".into())
            .spawn(move || unsafe {
                let class_name: Vec<u16> = "QubicSwapWalletLifecycle\0".encode_utf16().collect();
                let instance = GetModuleHandleW(std::ptr::null());
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: class_name.as_ptr(),
                    ..std::mem::zeroed()
                };
                if RegisterClassW(&class) == 0 {
                    let _ = ready.send(Err(format!(
                        "Could not register lifecycle window: {}",
                        GetLastError()
                    )));
                    return;
                }
                // A hidden top-level window receives broadcast power messages; message-only windows do not.
                let window = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    instance,
                    std::ptr::null(),
                );
                if window.is_null() {
                    let _ = ready.send(Err(format!(
                        "Could not create lifecycle window: {}",
                        GetLastError()
                    )));
                    UnregisterClassW(class_name.as_ptr(), instance);
                    return;
                }
                if WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) == 0 {
                    let _ = ready.send(Err(format!(
                        "Could not subscribe to session locks: {}",
                        GetLastError()
                    )));
                    DestroyWindow(window);
                    UnregisterClassW(class_name.as_ptr(), instance);
                    return;
                }
                let _ = ready.send(Ok(()));
                let mut message = std::mem::zeroed();
                while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                // This runs after native dispatch has returned, so failure delivery cannot block an OS callback.
                on_failure("Windows lifecycle message loop stopped".into());
                WTSUnRegisterSessionNotification(window);
                DestroyWindow(window);
                UnregisterClassW(class_name.as_ptr(), instance);
            })
            .map_err(|error| format!("Could not start Windows lifecycle listener: {error}"))?;
        result
            .recv()
            .map_err(|error| format!("Windows lifecycle listener stopped: {error}"))?
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{Events, Failure};
    use std::collections::HashMap;
    use zbus::{
        blocking::{Connection, MessageIterator, Proxy},
        message::Type,
        zvariant::{OwnedObjectPath, OwnedValue},
        MatchRule, Message,
    };

    pub fn install(events: Events, on_failure: Failure) -> Result<(), String> {
        subscribe(events, on_failure)
            .map_err(|error| format!("Could not subscribe to logind lifecycle events: {error}"))
    }

    fn subscribe(events: Events, on_failure: Failure) -> Result<(), Box<dyn std::error::Error>> {
        let connection = Connection::system()?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.login1")?
            .build();
        let messages = MessageIterator::for_match_rule(rule, &connection, None)?;
        let session_path = resolve_session(&connection)?;
        std::thread::Builder::new()
            .name("wallet-logind-events".into())
            .spawn(move || {
                for result in messages {
                    let message = match result {
                        Ok(message) => message,
                        Err(error) => {
                            // Deliver monitor failure directly; it must not be dropped behind a queued lock.
                            on_failure(format!("Wallet logind listener stopped: {error}"));
                            return;
                        }
                    };
                    let (action, recheck_session) =
                        match notification_action(&message, session_path.as_str()) {
                            Ok(action) => action,
                            Err(error) => {
                                on_failure(error);
                                return;
                            }
                        };
                    let locked = match action {
                        Action::Ignore => false,
                        Action::Lock => true,
                        Action::ReadLockedHint => {
                            // Read the authoritative value when the signal invalidates rather than carries it.
                            let state = Proxy::new(
                                &connection,
                                "org.freedesktop.login1",
                                session_path.as_str(),
                                "org.freedesktop.login1.Session",
                            )
                            .and_then(|session| session.get_property::<bool>("LockedHint"));
                            match state {
                                Ok(value) => value,
                                Err(error) => {
                                    eprintln!("Could not read changed logind lock state: {error}");
                                    true
                                }
                            }
                        }
                    };
                    if locked {
                        let _ = events.try_send(());
                    }
                    if recheck_session {
                        match resolve_session(&connection) {
                            Ok(current) if current == session_path => {}
                            Ok(_) => {
                                on_failure("Wallet login session changed".into());
                                return;
                            }
                            Err(error) => {
                                on_failure(format!(
                                    "Could not verify wallet login session: {error}"
                                ));
                                return;
                            }
                        }
                    }
                }
                on_failure("Wallet logind event stream ended".into());
            })?;
        Ok(())
    }

    // User-service apps lack a process session, so require one unambiguous desktop owned by their user.
    fn resolve_session(
        connection: &Connection,
    ) -> Result<OwnedObjectPath, Box<dyn std::error::Error>> {
        let manager = Proxy::new(
            connection,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )?;
        match manager.call::<_, _, OwnedObjectPath>("GetSessionByPID", &(std::process::id(),)) {
            Ok(path) => return Ok(path),
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "org.freedesktop.login1.NoSessionForPID" => {}
            Err(error) => return Err(error.into()),
        }
        let owner_path: OwnedObjectPath = manager.call("GetUserByPID", &(std::process::id(),))?;
        let owner = Proxy::new(
            connection,
            "org.freedesktop.login1",
            owner_path.as_str(),
            "org.freedesktop.login1.User",
        )?;
        let uid: u32 = owner.get_property("UID")?;
        let (_, display): (String, OwnedObjectPath) = owner.get_property("Display")?;
        let sessions: Vec<(String, OwnedObjectPath)> = owner.get_property("Sessions")?;
        let mut desktops = Vec::new();
        for (_, path) in sessions {
            let session = Proxy::new(
                connection,
                "org.freedesktop.login1",
                path.as_str(),
                "org.freedesktop.login1.Session",
            )?;
            desktops.push(DesktopSession {
                user: session.get_property("User")?,
                kind: session.get_property("Type")?,
                class: session.get_property("Class")?,
                state: session.get_property("State")?,
                path: path.clone(),
            });
        }
        Ok(verified_desktop(uid, &owner_path, display, desktops)?)
    }

    struct DesktopSession {
        path: OwnedObjectPath,
        user: (u32, OwnedObjectPath),
        kind: String,
        class: String,
        state: String,
    }

    fn verified_desktop(
        uid: u32,
        owner: &OwnedObjectPath,
        display: OwnedObjectPath,
        sessions: Vec<DesktopSession>,
    ) -> Result<OwnedObjectPath, String> {
        let mut selected = None;
        for session in sessions {
            if session.class != "user"
                || !matches!(session.kind.as_str(), "x11" | "wayland" | "mir")
                || !matches!(session.state.as_str(), "active" | "online")
            {
                continue;
            }
            if session.user.0 != uid || session.user.1 != *owner {
                return Err("Desktop login session belongs to another user".into());
            }
            if selected.replace(session.path).is_some() {
                return Err(
                    "Cannot identify the wallet desktop among multiple graphical sessions".into(),
                );
            }
        }
        match selected {
            Some(path) if path == display && path.as_str() != "/" => Ok(path),
            _ => Err("No verified graphical login session for the wallet".into()),
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Action {
        Ignore,
        Lock,
        ReadLockedHint,
    }

    // Session ownership is checked after any immediate lock work has been queued.
    fn notification_action(
        message: &Message,
        session_path: &str,
    ) -> Result<(Action, bool), String> {
        let header = message.header();
        let interface = header.interface().map(|value| value.as_str());
        let member = header.member().map(|value| value.as_str());
        let path = header.path().map(|value| value.as_str());
        if interface == Some("org.freedesktop.login1.Manager")
            && matches!(member, Some("SessionNew" | "SessionRemoved"))
            && path == Some("/org/freedesktop/login1")
        {
            let (_, changed_path) = message
                .body()
                .deserialize::<(String, OwnedObjectPath)>()
                .map_err(|error| format!("Invalid logind session change: {error}"))?;
            if member == Some("SessionRemoved") && changed_path.as_str() == session_path {
                return Err("Wallet login session ended".into());
            }
            return Ok((Action::Ignore, true));
        }
        if interface == Some("org.freedesktop.login1.Manager")
            && member == Some("PrepareForSleep")
            && path == Some("/org/freedesktop/login1")
        {
            let (sleeping,) = message
                .body()
                .deserialize::<(bool,)>()
                .map_err(|error| format!("Invalid logind sleep notification: {error}"))?;
            return Ok((
                if sleeping {
                    Action::Lock
                } else {
                    Action::Ignore
                },
                false,
            ));
        }
        // LightDM can request a session lock without the locker setting LockedHint.
        if interface == Some("org.freedesktop.login1.Session")
            && member == Some("Lock")
            && path == Some(session_path)
        {
            return Ok((Action::Lock, false));
        }
        if interface != Some("org.freedesktop.DBus.Properties")
            || member != Some("PropertiesChanged")
            || !path.is_some_and(|path| path.starts_with("/org/freedesktop/login1/session/"))
        {
            return Ok((Action::Ignore, false));
        }
        let (interface, changed, invalidated) = message
            .body()
            .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
            .map_err(|error| format!("Invalid logind session notification: {error}"))?;
        if interface != "org.freedesktop.login1.Session" {
            return Ok((Action::Ignore, false));
        }
        for name in ["Type", "State"] {
            if let Some(value) = changed.get(name) {
                <&str>::try_from(value)
                    .map_err(|error| format!("Invalid logind session {name}: {error}"))?;
            }
        }
        let session_changed = changed.contains_key("Type")
            || changed.contains_key("State")
            || invalidated
                .iter()
                .any(|name| matches!(name.as_str(), "Type" | "State"));
        if path != Some(session_path) {
            return Ok((Action::Ignore, session_changed));
        }
        let locked = changed
            .get("LockedHint")
            .map(bool::try_from)
            .transpose()
            .map_err(|error| format!("Invalid logind LockedHint: {error}"))?;
        if invalidated.iter().any(|property| property == "LockedHint") {
            return Ok((Action::ReadLockedHint, session_changed));
        }
        Ok((
            if locked == Some(true) {
                Action::Lock
            } else {
                Action::Ignore
            },
            session_changed,
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        const SESSION: &str = "/org/freedesktop/login1/session/test";
        const OWNER: &str = "/org/freedesktop/login1/user/_1000";

        fn desktop(path: &str) -> DesktopSession {
            DesktopSession {
                path: OwnedObjectPath::try_from(path).unwrap(),
                user: (1000, OwnedObjectPath::try_from(OWNER).unwrap()),
                kind: "wayland".into(),
                class: "user".into(),
                state: "active".into(),
            }
        }

        fn select(sessions: Vec<DesktopSession>) -> Result<OwnedObjectPath, String> {
            verified_desktop(
                1000,
                &OwnedObjectPath::try_from(OWNER).unwrap(),
                OwnedObjectPath::try_from(SESSION).unwrap(),
                sessions,
            )
        }

        #[test]
        fn desktop_selection_requires_the_primary_session_and_matching_owner() {
            assert_eq!(select(vec![desktop(SESSION)]).unwrap().as_str(), SESSION);
            assert!(select(vec![desktop("/org/freedesktop/login1/session/other")]).is_err());
            let mut wrong_uid = desktop(SESSION);
            wrong_uid.user.0 = 1001;
            assert!(select(vec![wrong_uid]).is_err());
            let mut wrong_owner = desktop(SESSION);
            wrong_owner.user.1 = OwnedObjectPath::try_from("/other/user").unwrap();
            assert!(select(vec![wrong_owner]).is_err());
        }

        #[test]
        fn desktop_selection_rejects_missing_ambiguous_or_ineligible_sessions() {
            assert!(select(vec![]).is_err());
            assert!(select(vec![
                desktop(SESSION),
                desktop("/org/freedesktop/login1/session/other")
            ])
            .is_err());
            for (kind, class, state) in [
                ("tty", "user", "active"),
                ("wayland", "greeter", "active"),
                ("wayland", "user", "closing"),
                ("wayland", "user", "opening"),
            ] {
                let mut session = desktop(SESSION);
                session.kind = kind.into();
                session.class = class.into();
                session.state = state.into();
                assert!(select(vec![session]).is_err());
            }
        }

        #[test]
        fn desktop_selection_ignores_text_sessions_without_guessing_another_desktop() {
            let mut text = desktop("/org/freedesktop/login1/session/ssh");
            text.kind = "tty".into();
            assert_eq!(
                select(vec![text, desktop(SESSION)]).unwrap().as_str(),
                SESSION
            );
        }

        #[test]
        fn session_creation_rechecks_and_selected_removal_fails() {
            for member in ["SessionNew", "SessionRemoved"] {
                let signal = Message::signal(
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                    member,
                )
                .unwrap();
                let message = signal
                    .build(&(
                        "other",
                        OwnedObjectPath::try_from("/other/session").unwrap(),
                    ))
                    .unwrap();
                assert_eq!(
                    notification_action(&message, SESSION).unwrap(),
                    (Action::Ignore, true)
                );
            }
            let removed = || {
                Message::signal(
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                    "SessionRemoved",
                )
                .unwrap()
            };
            assert!(notification_action(
                &removed()
                    .build(&("test", OwnedObjectPath::try_from(SESSION).unwrap()))
                    .unwrap(),
                SESSION
            )
            .is_err());
            assert!(notification_action(&removed().build(&(true,)).unwrap(), SESSION).is_err());
        }

        #[test]
        fn desktop_metadata_changes_recheck_without_discarding_a_lock() {
            for name in ["Type", "State"] {
                let message = properties(
                    "/org/freedesktop/login1/session/other",
                    "org.freedesktop.login1.Session",
                    HashMap::from([(
                        name.into(),
                        OwnedValue::from(zbus::zvariant::Str::from("online")),
                    )]),
                    vec![],
                );
                assert_eq!(
                    notification_action(&message, SESSION).unwrap(),
                    (Action::Ignore, true)
                );
                let message = properties(
                    SESSION,
                    "org.freedesktop.login1.Session",
                    HashMap::new(),
                    vec![name.into()],
                );
                assert_eq!(
                    notification_action(&message, SESSION).unwrap(),
                    (Action::Ignore, true)
                );
            }
            let message = properties(
                SESSION,
                "org.freedesktop.login1.Session",
                HashMap::from([("LockedHint".into(), OwnedValue::from(true))]),
                vec!["Type".into()],
            );
            assert_eq!(
                notification_action(&message, SESSION).unwrap(),
                (Action::Lock, true)
            );
            let message = properties(
                SESSION,
                "org.freedesktop.login1.Session",
                HashMap::new(),
                vec!["LockedHint".into(), "State".into()],
            );
            assert_eq!(
                notification_action(&message, SESSION).unwrap(),
                (Action::ReadLockedHint, true)
            );
        }

        #[test]
        fn malformed_desktop_metadata_is_rejected_before_session_rechecking() {
            for path in [SESSION, "/org/freedesktop/login1/session/other"] {
                for name in ["Type", "State"] {
                    let message = properties(
                        path,
                        "org.freedesktop.login1.Session",
                        HashMap::from([(name.into(), OwnedValue::from(1u32))]),
                        vec![],
                    );
                    assert!(notification_action(&message, SESSION).is_err());
                }
            }
        }

        fn properties(
            path: &str,
            interface: &str,
            changed: HashMap<String, OwnedValue>,
            invalidated: Vec<String>,
        ) -> Message {
            Message::signal(path, "org.freedesktop.DBus.Properties", "PropertiesChanged")
                .unwrap()
                .build(&(interface, changed, invalidated))
                .unwrap()
        }

        #[test]
        fn sleep_requires_a_valid_boolean_on_the_manager_path() {
            let signal = || {
                Message::signal(
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                    "PrepareForSleep",
                )
                .unwrap()
            };
            assert_eq!(
                notification_action(&signal().build(&(true,)).unwrap(), SESSION).unwrap(),
                (Action::Lock, false)
            );
            assert_eq!(
                notification_action(&signal().build(&(false,)).unwrap(), SESSION).unwrap(),
                (Action::Ignore, false)
            );
            assert!(notification_action(&signal().build(&("invalid",)).unwrap(), SESSION).is_err());
        }

        #[test]
        fn only_a_lock_request_for_our_session_locks_signing() {
            for (path, member, expected) in [
                (SESSION, "Lock", Action::Lock),
                (SESSION, "Unlock", Action::Ignore),
                (
                    "/org/freedesktop/login1/session/other",
                    "Lock",
                    Action::Ignore,
                ),
            ] {
                let message = Message::signal(path, "org.freedesktop.login1.Session", member)
                    .unwrap()
                    .build(&())
                    .unwrap();
                assert_eq!(
                    notification_action(&message, SESSION).unwrap(),
                    (expected, false)
                );
            }
        }

        #[test]
        fn session_lock_values_and_invalidations_remain_distinct() {
            for (locked, action) in [(true, Action::Lock), (false, Action::Ignore)] {
                let changed = HashMap::from([("LockedHint".into(), OwnedValue::from(locked))]);
                let message =
                    properties(SESSION, "org.freedesktop.login1.Session", changed, vec![]);
                assert_eq!(notification_action(&message, SESSION).unwrap().0, action);
            }
            let message = properties(
                SESSION,
                "org.freedesktop.login1.Session",
                HashMap::new(),
                vec!["LockedHint".into()],
            );
            assert_eq!(
                notification_action(&message, SESSION).unwrap().0,
                Action::ReadLockedHint
            );
            let changed = HashMap::from([("LockedHint".into(), OwnedValue::from(1u32))]);
            let message = properties(
                SESSION,
                "org.freedesktop.login1.Session",
                changed,
                vec!["LockedHint".into()],
            );
            assert!(notification_action(&message, SESSION).is_err());
        }

        #[test]
        fn malformed_session_envelope_fails_but_unrelated_signals_are_ignored() {
            let message = Message::signal(
                SESSION,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
            )
            .unwrap()
            .build(&(true,))
            .unwrap();
            assert!(notification_action(&message, SESSION).is_err());
            let message = properties(
                "/other/session",
                "org.freedesktop.login1.Session",
                HashMap::from([("LockedHint".into(), OwnedValue::from(1u32))]),
                vec![],
            );
            assert_eq!(
                notification_action(&message, SESSION).unwrap().0,
                Action::Ignore
            );
            let message = properties(
                SESSION,
                "org.freedesktop.login1.Other",
                HashMap::from([("LockedHint".into(), OwnedValue::from(1u32))]),
                vec![],
            );
            assert_eq!(
                notification_action(&message, SESSION).unwrap().0,
                Action::Ignore
            );
            let message = properties(
                SESSION,
                "org.freedesktop.login1.Session",
                HashMap::from([("OtherProperty".into(), OwnedValue::from(1u32))]),
                vec![],
            );
            assert_eq!(
                notification_action(&message, SESSION).unwrap().0,
                Action::Ignore
            );
        }
    }
}
