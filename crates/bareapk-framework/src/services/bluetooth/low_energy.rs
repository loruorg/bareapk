//! `IBluetoothGatt`: small devices with little power. A scan runs and finds none, and a connection fails after its time.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::{CONNECT, Context, Entry, Own, SCAN, alarm, answer, check, nobody, quiet};

pub(super) static GATT: Entry =
    Entry { name: "bluetooth_gatt", interface: "android/bluetooth/IBluetoothGatt", make: Some(make) };

const SUCCESS: i32 = 0;
/// What a phone says when the other side does not answer, and how long it waits for that.
const NO_ANSWER: i32 = 133;
const PATIENCE_MS: i64 = 30_000;

#[derive(Default)]
struct Clients {
    last: i32,
    /// `IBluetoothGattCallback` with its number.
    all: Vec<(i32, Arc<Global>)>,
}

#[derive(Default)]
struct Hub(Mutex<Clients>);

/// Gives a scanner its number. The one who asks sleeps until then with its thread, so another one brings the answer.
fn register_scanner(env: &Env, own: &Own, callback: Ref) -> Result<(), Thrown> {
    check(env, own, SCAN, "registerScanner")?;
    let number = {
        let hub = env.vm().extension::<Hub>();
        let mut clients = hub.0.lock();
        clients.last += 1;
        clients.last
    };
    let (vm, callback) = (env.vm().clone(), Arc::new(env.global(callback)));
    let tell = move || {
        let Ok(env) = vm.attach("bluetooth", true) else { return };
        let told: Result<(), Thrown> =
            env.call(callback.get(&env), "onScannerRegistered", "(II)V", (SUCCESS, number));
        if let Err(thrown) = told {
            env.catch(thrown);
        }
    };
    bareapk_mem::spawn("bluetooth", bareapk_mem::STACK, tell)
        .map(drop)
        .map_err(|e| env.throw("java/lang/IllegalStateException", &format!("no thread for a scan: {e}")))
}

fn register_client(env: &Env, own: &Own, callback: Ref) -> Result<(), Thrown> {
    check(env, own, CONNECT, "registerClient")?;
    let callback = Arc::new(env.global(callback));
    let number = {
        let hub = env.vm().extension::<Hub>();
        let mut clients = hub.0.lock();
        clients.last += 1;
        let number = clients.last;
        clients.all.push((number, callback.clone()));
        number
    };
    alarm::after(env, 0, move |env| {
        env.call(callback.get(env), "onClientRegistered", "(II)V", (SUCCESS, number))
    });
    Ok(())
}

fn connect(env: &Env, number: i32, address: Option<String>) {
    let address = address.unwrap_or_default();
    alarm::after(env, PATIENCE_MS, move |env| {
        let client = {
            let hub = env.vm().extension::<Hub>();
            let clients = hub.0.lock();
            clients.all.iter().find(|(own, _)| *own == number).map(|(_, callback)| callback.clone())
        };
        // The app can have closed it in the meantime.
        let Some(client) = client else { return Ok(()) };
        let arguments = (NO_ANSWER, number, false, env.new_string(&address)?);
        env.call(client.get(env), "onClientConnectionState", "(IIZLjava/lang/String;)V", arguments)
    });
}

fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(context.session.clone())
        .otherwise(nobody)
        .method("registerScanner", |s: &Own, env: &Env, callback: Ref, _source: Ref, _app: Ref, to: Ref| {
            register_scanner(env, s, callback)?;
            answer(env, to, Ref::NULL)
        })
        .method(
            "startScan",
            |_: &Own, env: &Env, _number: i32, _how: Ref, _filters: Ref, _app: Ref, to: Ref| {
                answer(env, to, Ref::NULL)
            },
        )
        .method("stopScan", quiet::of_number)
        .method("unregisterScanner", quiet::of_number)
        .method("flushPendingBatchResults", quiet::of_number)
        .method(
            "registerClient",
            |s: &Own, env: &Env, _id: Ref, callback: Ref, _eatt: bool, _app: Ref, to: Ref| {
                register_client(env, s, callback)?;
                answer(env, to, Ref::NULL)
            },
        )
        .method("unregisterClient", |_: &Own, env: &Env, number: i32, _app: Ref, to: Ref| {
            env.vm().extension::<Hub>().0.lock().all.retain(|(own, _)| *own != number);
            answer(env, to, Ref::NULL)
        })
        .method(
            "clientConnect",
            |_: &Own,
             env: &Env,
             number: i32,
             address: Option<String>,
             _kind: i32,
             _direct: bool,
             _way: i32,
             _opportunistic: bool,
             _speed: i32,
             _app: Ref,
             to: Ref| {
                connect(env, number, address);
                answer(env, to, Ref::NULL)
            },
        )
        .method("clientDisconnect", |_: &Own, env: &Env, _number: i32, _address: Ref, _app: Ref, to: Ref| {
            answer(env, to, Ref::NULL)
        })
        .method("getDevicesMatchingConnectionStates", quiet::of_object)
        .build(env)
}
