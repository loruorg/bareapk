//! `ServiceWorkerController`: programs that pages leave in the browser, and who answers their requests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use bareapk_vm::{Env, Global, Kind, Ref, This, Thrown};
use bareapk_web::browser::ServiceLoad;
use bareapk_web::page::{Decision, LoadError};
use parking_lot::Mutex;

use super::stores::{W, single};
use super::{Web, requests};

/// Settings of service workers. The engine treats them as the pages that they belong to.
#[derive(Default)]
struct WorkerSettings {
    cache: AtomicI32,
    content: AtomicBool,
    file: AtomicBool,
    blocks: AtomicBool,
    client: Mutex<Option<Arc<Global>>>,
}

pub(super) fn service_workers(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/android/webview/chromium/ServiceWorkerController";
    const SETTINGS: &str = "com/android/webview/chromium/ServiceWorkerWebSettings";
    type S = This<Arc<WorkerSettings>>;
    fn settings(env: &Env) -> Result<Ref, Thrown> {
        let own = own_settings(env);
        Kind::ensure(env, SETTINGS, || {
            let get = |f: &AtomicBool| f.load(Ordering::Relaxed);
            Kind::new(SETTINGS, "android/webkit/ServiceWorkerWebSettings", &[])
                .method("setCacheMode", |s: &S, _: &Env, mode: i32| {
                    s.cache.store(mode + 1, Ordering::Relaxed)
                })
                .method("getCacheMode", |s: &S, _: &Env| s.cache.load(Ordering::Relaxed) - 1)
                .method("setAllowContentAccess", |s: &S, _: &Env, on: bool| {
                    s.content.store(on, Ordering::Relaxed)
                })
                .method("getAllowContentAccess", move |s: &S, _: &Env| get(&s.content))
                .method("setAllowFileAccess", |s: &S, _: &Env, on: bool| s.file.store(on, Ordering::Relaxed))
                .method("getAllowFileAccess", move |s: &S, _: &Env| get(&s.file))
                .method("setBlockNetworkLoads", |s: &S, _: &Env, on: bool| {
                    s.blocks.store(on, Ordering::Relaxed)
                })
                .method("getBlockNetworkLoads", move |s: &S, _: &Env| get(&s.blocks))
        })?;
        env.new_of_kind(SETTINGS, "()V", (), own)
    }
    let web = super::web(env)?;
    web.host.set_service_load(Some(load_with(&web, own_settings(env))));
    single(env, CLASS, || {
        Kind::new(CLASS, "android/webkit/ServiceWorkerController", &[])
            .method("getServiceWorkerWebSettings", |_: &W, env: &Env| settings(env))
            .method("setServiceWorkerClient", |_: &W, env: &Env, client: Ref| {
                *own_settings(env).client.lock() = (!client.is_null()).then(|| Arc::new(env.global(client)));
            })
    })
}

fn own_settings(env: &Env) -> Arc<WorkerSettings> {
    env.vm().extension_or(|| WorkerSettings {
        content: AtomicBool::new(true),
        file: AtomicBool::new(true),
        ..WorkerSettings::default()
    })
}

/// Asks the app on the thread for requests, as a phone does it.
fn load_with(web: &Arc<Web>, settings: Arc<WorkerSettings>) -> ServiceLoad {
    let web = Arc::downgrade(web);
    Arc::new(move |request, reply| {
        let Some(web) = web.upgrade() else { return reply(Decision::Fail(LoadError::Aborted)) };
        let settings = settings.clone();
        web.requests.run(move |env| {
            let client = settings.client.lock().clone();
            let own = client.map(|client| requests::load_for_service(env, client.get(env), &request));
            reply(match own {
                Some(decision) if !matches!(decision, Decision::Continue) => decision,
                _ if settings.blocks.load(Ordering::Relaxed) => Decision::Fail(LoadError::Blocked),
                _ => Decision::Continue,
            });
        });
    })
}
