//! `IUiAutomationConnection`: what a test may do with the whole device. It sees every window as a service for accessibility
//! does, sends events, takes pictures and runs commands of the shell.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bareapk_control::{Orientation, Request};
use bareapk_os::Fd;
use bareapk_shell::Streams;
use bareapk_vm::{Env, Global, Ref, Thrown};

use super::accessibility::accessibility;
use super::inject::{WAIT_FOR_FINISH, inject};
use crate::java;
use crate::natives::os::binder;
use crate::natives::os::looper::{self, Looper};
use crate::screen;
use crate::session::{Session, ShellRights};

const INTERFACE: &str = "android/app/IUiAutomationConnection";
/// `UiAutomation.FLAG_DONT_USE_ACCESSIBILITY`.
const WITHOUT_ACCESSIBILITY: i32 = 2;
/// `UiAutomation.ROTATION_*` that are no rotation: the present one stays, or the device turns again by itself.
const FREEZE_CURRENT: i32 = -1;
const UNFREEZE: i32 = -2;
/// A main thread that is busy for longer opens the windows for the test later.
const PATIENCE: Duration = Duration::from_millis(500);

struct Automation {
    session: Arc<Session>,
}

impl Automation {
    fn connect(&self, env: &Env, client: Ref, flags: i32) -> Result<(), Thrown> {
        if flags & WITHOUT_ACCESSIBILITY != 0 {
            return Ok(());
        }
        let services = accessibility(env);
        services.connect_tool(env, client)?;
        // The windows open their way for services on the main thread. The first question of a test comes right after this call.
        let is_main = Looper::of_this_thread(env.vm()).zip(looper::main(env.vm()));
        if !is_main.is_some_and(|(own, main)| Arc::ptr_eq(&own, &main)) {
            let end = Instant::now() + PATIENCE;
            while !services.sees_windows(env)? && Instant::now() < end {
                env.blocking(|| std::thread::sleep(Duration::from_millis(1)));
            }
        }
        Ok(())
    }

    fn disconnect(&self, env: &Env) -> Result<(), Thrown> {
        accessibility(env).disconnect_tool(env)
    }

    fn inject(&self, env: &Env, event: Ref, wait: bool) -> Result<bool, Thrown> {
        inject(env, event, if wait { WAIT_FOR_FINISH } else { 0 })
    }

    /// A part of the screen as a `Bitmap`, or null before the app has drawn.
    fn screenshot(&self, env: &Env, part: Ref) -> Result<Ref, Thrown> {
        let shot = env.blocking(|| screen::of(env.vm()).picture(&self.session, true));
        // Tests take no picture for a fault, also while no app shows anything.
        let picture = shot.map_or_else(|| screen::dark(&self.session), |shot| shot.picture);
        let (width, height) = (picture.width as i32, picture.height as i32);
        let (mut left, mut top, mut right, mut bottom) = (0, 0, width, height);
        if !part.is_null() {
            let side = |name: &str| env.field::<i32>(part, name);
            left = side("left")?.clamp(0, width);
            top = side("top")?.clamp(0, height);
            right = side("right")?.clamp(left, width);
            bottom = side("bottom")?.clamp(top, height);
        }
        if left == right || top == bottom {
            return Err(env.throw_argument("the crop is outside of the screen"));
        }
        let rows = picture.pixels.chunks_exact(width as usize * 4);
        let rows = rows.skip(top as usize).take((bottom - top) as usize);
        let cells = rows.flat_map(|row| row[left as usize * 4..right as usize * 4].as_chunks::<4>().0);
        let colors: Vec<i32> = cells.map(|c| i32::from_be_bytes([c[3], c[0], c[1], c[2]])).collect();
        let config = env.static_field::<Ref>("android/graphics/Bitmap$Config", "ARGB_8888")?;
        let types = "([IIILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;";
        let arguments = (env.new_array_from(&colors)?, right - left, bottom - top, config);
        env.call_static("android/graphics/Bitmap", "createBitmap", types, arguments)
    }

    fn set_rotation(&self, env: &Env, rotation: i32) -> Result<bool, Thrown> {
        let orientation = match rotation {
            0 => Orientation::Portrait,
            1 => Orientation::Landscape,
            2 => Orientation::ReversePortrait,
            3 => Orientation::ReverseLandscape,
            FREEZE_CURRENT | UNFREEZE => return Ok(true),
            _ => return Err(env.throw_argument("Invalid rotation.")),
        };
        self.ask(env, Request::Rotate { orientation })?;
        Ok(true)
    }

    /// Asks the session as a controller does, from a thread that does not run Java code.
    fn ask(&self, env: &Env, request: Request) -> Result<(), Thrown> {
        let Some(engine) = crate::engine::shell::engine(env.vm()) else {
            return Err(env.throw_state("the session is not ready"));
        };
        let answer = env.blocking(|| bareapk_control::Engine::handle(&engine, request));
        answer.map(drop).map_err(|e| env.throw_state(&e.message))
    }

    fn set_permission(&self, env: &Env, package: String, name: String, on: bool) -> Result<(), Thrown> {
        let Some(app) = self.session.package(&package) else {
            return Err(env.throw_argument(&format!("Unknown package: {package}")));
        };
        if !app.manifest.permissions.iter().any(|p| p.name == name) {
            let text = format!("Package {package} has not requested permission {name}");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        app.set_permission(name.clone(), on);
        super::policy::permission_changed(env, &package, &name)
    }

    /// Runs a program with files of the test as its streams. As on a device, no shell reads the line first.
    fn run(&self, env: &Env, line: String, output: Ref, input: Ref, errors: Ref) -> Result<(), Thrown> {
        let os = env.vm().os().clone();
        let number = |file: Ref| -> Result<Fd, Thrown> {
            if file.is_null() { Ok(-1) } else { env.call(file, "getFd", "()I", ()) }
        };
        // A tool with a process of its own has sent copies, and waits for the end of its stream until they are closed.
        let are_copies = binder::calling_pid(env) != os.getpid();
        let mut own = Vec::new();
        for file in [input, output, errors] {
            // The test closes its own files when this call is over.
            let copy = match number(file)? {
                -1 => os.open("/dev/null", bareapk_os::abi::O_RDWR | bareapk_os::abi::O_CLOEXEC, 0),
                file => os.dup(file),
            };
            own.push(copy.map_err(|e| env.throw_io(e.message()))?);
            if are_copies && !file.is_null() {
                env.call::<()>(file, "close", "()V", ())?;
            }
        }
        let shell = crate::engine::shell::of_tests(env.vm());
        let shell = shell.ok_or_else(|| env.throw_state("the session is not ready"))?;
        let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        let streams = Streams::of_files(&os, own[0], own[1], own[2]);
        let run = move || {
            shell.exec(&words, None, &[], streams);
            for file in own {
                // The test reads the end of the stream now. An error of closing has nobody to hear it.
                let _ = os.close(file);
            }
        };
        let thread = std::thread::Builder::new().name("shell".into()).spawn(run);
        thread.map(drop).map_err(|e| env.throw_io(&e.to_string()))
    }
}

/// The way of tests to the device. All tools of a session have the same.
#[derive(Default)]
struct Way(OnceLock<Global>);

/// The way of the tests of this process, and of a tool with a process of its own, to the device.
pub(crate) fn connection(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    let way = env.vm().extension::<Way>();
    if let Some(known) = way.0.get() {
        return Ok(known.get(env));
    }
    let new = env.global(make(env, session)?);
    Ok(way.0.get_or_init(|| new).get(env))
}

fn make(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    type T = Automation;
    let value = T { session: session.clone() };
    let service = crate::services::object(env, "com/bareapk/service/automation", INTERFACE, value)
        .otherwise(java::empty)
        .method("connect", T::connect)
        .method("disconnect", T::disconnect)
        .method("shutdown", |_: &T, _: &Env| {})
        .method("injectInputEvent", T::inject)
        .method("syncInputTransactions", |_: &T, _: &Env| {})
        .method("takeScreenshot", T::screenshot)
        .method("setRotation", T::set_rotation)
        .method("grantRuntimePermission", |t: &T, env: &Env, package: String, name: String| {
            t.set_permission(env, package, name, true)
        })
        .method("revokeRuntimePermission", |t: &T, env: &Env, package: String, name: String| {
            t.set_permission(env, package, name, false)
        })
        .method("executeShellCommand", |t: &T, env: &Env, line: String, output: Ref, input: Ref| {
            t.run(env, line, output, input, Ref::NULL)
        })
        .method("executeShellCommandWithStderr", T::run)
        .method("adoptShellPermissionIdentity", |t: &T, env: &Env, _user: i32, names: Ref| {
            let rights = if names.is_null() {
                ShellRights::All
            } else {
                let names = env.elements::<Ref>(names)?;
                ShellRights::Some(names.iter().map(|name| env.string(name)).collect::<Result<_, _>>()?)
            };
            t.session.set_shell_rights(rights);
            Ok::<(), Thrown>(())
        })
        .method("dropShellPermissionIdentity", |t: &T, _: &Env| {
            t.session.set_shell_rights(ShellRights::None);
        })
        .build(env)?;
    super::publish(env, service, INTERFACE)
}
