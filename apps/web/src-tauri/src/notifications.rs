//! The system's own notifications, with buttons and a field for an answer.

use crate::background::Notice;
use tauri::AppHandle;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Access {
    /// Or not decided yet: the system is still asking.
    Allowed,
    /// Someone turned them off for NB Code.
    Denied,
    /// The system doesn't take any from this copy of the app, for example because it isn't signed.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Unavailable,
}

/// The daemon shows them there, for the browser as well.
#[cfg(not(target_os = "macos"))]
mod system {
    use super::*;
    use crate::{daemon_port, http_local_request};
    use std::time::Duration;

    pub fn listen(_: &AppHandle) {}

    pub fn ask() -> Access {
        Access::Allowed
    }

    pub fn show(_: &[Notice], new: &[Notice], _: Access) {
        for notice in new {
            let body = serde_json::json!({ "title": notice.title, "body": notice.body }).to_string();
            http_local_request(daemon_port(), "POST", "/api/notify", Some(&body), Duration::from_secs(5));
        }
    }

    pub fn remove(_: &[String]) {}
    pub fn remove_all() {}
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use crate::{background, daemon_port, http_local_request};
    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, DefinedClass, define_class, msg_send};
    use objc2_foundation::{NSArray, NSBundle, NSError, NSSet, NSString};
    use objc2_user_notifications::*;
    use std::ptr::NonNull;
    use std::sync::mpsc;
    use std::time::Duration;

    const SYSTEM_LIMIT: Duration = Duration::from_secs(2);

    define_class!(
        // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
        #[unsafe(super(NSObject))]
        #[name = "NBCodeNotifications"]
        #[ivars = AppHandle]
        struct Listener;

        unsafe impl NSObjectProtocol for Listener {}

        unsafe impl UNUserNotificationCenterDelegate for Listener {
            /// The daemon only tells this app when nobody looks, so it is shown even while the app is in front.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _: &UNUserNotificationCenter,
                _: &UNNotification,
                done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                use UNNotificationPresentationOptions as Show;
                done.call((Show::Banner | Show::List | Show::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn answered(&self, _: &UNUserNotificationCenter, response: &UNNotificationResponse, done: &DynBlock<dyn Fn()>) {
                let request = response.notification().request();
                let content = request.content();
                let action = response.actionIdentifier();
                // SAFETY: constants of the system.
                let (opened, dismissed) = unsafe { (UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier) };
                if &*action == opened {
                    let path = content.targetContentIdentifier().map(|path| path.to_string());
                    background::open(self.ivars(), path.as_deref());
                } else if &*action != dismissed {
                    let text = response.downcast_ref::<UNTextInputNotificationResponse>().map(|typed| typed.userText().to_string());
                    let (thread, notice, action) =
                        (request.identifier().to_string(), content.categoryIdentifier().to_string(), action.to_string());
                    let path = content.targetContentIdentifier().map(|path| path.to_string()).unwrap_or_default();
                    std::thread::spawn(move || {
                        if let Err(body) = background::answer(&thread, &notice, &action, &text.unwrap_or_default()) {
                            let failed = Notice {
                                id: "failed".into(),
                                thread_id: thread,
                                title: "Your answer did not get through".into(),
                                body,
                                path,
                                ..Default::default()
                            };
                            add(&failed);
                        }
                    });
                }
                done.call(());
            }
        }
    );

    /// Without a bundle, as in a development build, asking for it would end the program.
    fn center() -> Option<Retained<UNUserNotificationCenter>> {
        NSBundle::mainBundle().bundleIdentifier().map(|_| UNUserNotificationCenter::currentNotificationCenter())
    }

    /// Has to be there before the app has finished starting, or a click that started it is lost.
    pub fn listen(app: &AppHandle) {
        let Some(center) = center() else { return };
        let listener = Listener::alloc().set_ivars(app.clone());
        // SAFETY: `init` of NSObject.
        let listener: Retained<Listener> = unsafe { msg_send![super(listener), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*listener)));
        // The system doesn't keep it, and it is needed until the app ends.
        std::mem::forget(listener);
    }

    /// Asks the person the first time. After that it only says what they chose.
    pub fn ask() -> Access {
        let Some(center) = center() else { return Access::Unavailable };
        let (tell, told) = mpsc::channel();
        let answer = RcBlock::new(move |granted: Bool, _: *mut NSError| {
            let _ = tell.send(granted.as_bool());
        });
        center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &answer);
        // No answer yet means that the person hasn't given one.
        if told.recv_timeout(SYSTEM_LIMIT).unwrap_or(true) {
            return Access::Allowed;
        }
        let (tell, told) = mpsc::channel();
        let read = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: valid for as long as the block runs.
            let _ = tell.send(unsafe { settings.as_ref() }.authorizationStatus() == UNAuthorizationStatus::Denied);
        });
        center.getNotificationSettingsWithCompletionHandler(&read);
        if told.recv_timeout(SYSTEM_LIMIT).unwrap_or(true) { Access::Denied } else { Access::Unavailable }
    }

    /// Buttons belong to a kind of notification that has to be known first, so each notice is its own kind.
    pub fn show(all: &[Notice], new: &[Notice], access: Access) {
        if access == Access::Unavailable {
            for notice in new {
                let body = serde_json::json!({ "title": notice.title, "body": notice.body }).to_string();
                http_local_request(daemon_port(), "POST", "/api/notify", Some(&body), Duration::from_secs(5));
            }
            return;
        }
        let Some(center) = center().filter(|_| !new.is_empty()) else { return };
        let kinds: Vec<_> = all.iter().filter(|notice| !notice.actions.is_empty()).map(kind).collect();
        center.setNotificationCategories(&NSSet::from_retained_slice(&kinds));
        new.iter().for_each(add);
    }

    fn kind(notice: &Notice) -> Retained<UNNotificationCategory> {
        let actions: Vec<_> = notice
            .actions
            .iter()
            .map(|action| {
                let (id, title) = (NSString::from_str(&action.action), NSString::from_str(&action.title));
                // A locked Mac doesn't let whoever walks by answer.
                let options = UNNotificationActionOptions::AuthenticationRequired;
                if action.kind != "text" {
                    return UNNotificationAction::actionWithIdentifier_title_options(&id, &title, options);
                }
                let (send, hint) = (NSString::from_str("Send"), NSString::from_str(&action.placeholder));
                UNTextInputNotificationAction::actionWithIdentifier_title_options_textInputButtonTitle_textInputPlaceholder(
                    &id, &title, options, &send, &hint,
                )
                .into_super()
            })
            .collect();
        UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
            &NSString::from_str(&notice.id),
            &NSArray::from_retained_slice(&actions),
            &NSArray::new(),
            UNNotificationCategoryOptions::empty(),
        )
    }

    fn add(notice: &Notice) {
        let Some(center) = center() else { return };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.title));
        content.setBody(&NSString::from_str(&notice.body));
        content.setCategoryIdentifier(&NSString::from_str(&notice.id));
        content.setTargetContentIdentifier(Some(&NSString::from_str(&notice.path)));
        if !notice.silent {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        // The same name replaces the one that is shown for this thread.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&notice.thread_id), &content, None);
        center.addNotificationRequest_withCompletionHandler(&request, None);
    }

    pub fn remove(threads: &[String]) {
        let Some(center) = center().filter(|_| !threads.is_empty()) else { return };
        let names: Vec<_> = threads.iter().map(|thread| NSString::from_str(thread)).collect();
        center.removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&names));
    }

    /// Those of the last time the app ran.
    pub fn remove_all() {
        if let Some(center) = center() {
            center.removeAllDeliveredNotifications();
        }
    }
}

pub use system::*;
