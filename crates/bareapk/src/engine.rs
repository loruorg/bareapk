//! The engine that a session of the real program runs: an app, and the ways into it from outside.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use bareapk_adb::{Keys, Server};
use bareapk_control::{Engine, EngineHost, Failure, FailureKind, Payload, Reply, Request, SessionOptions};

/// An app that `adb` can reach.
struct WithAdb {
    app: Arc<dyn Engine>,
    server: Server,
}

impl Engine for WithAdb {
    fn handle(&self, request: Request) -> Result<(Reply, Payload), Failure> {
        let (mut reply, payload) = self.app.handle(request)?;
        if let Reply::Info(info) = &mut reply {
            info.adb = Some(self.server.address().to_string());
        }
        Ok((reply, payload))
    }

    fn leave(&self) {
        self.app.leave();
    }
}

/// Starts an app, and the `adb` server when the options name a port for it.
pub fn start(options: SessionOptions, host: Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>, Failure> {
    let (port, platform) = (options.adb_port, options.image.clone());
    let app = Arc::new(bareapk_framework::App::start(options, host)?);
    if bareapk_framework::USES_START_IMAGE {
        crate::prepare::make_after_start(platform, &app);
    }
    let Some(port) = port else { return Ok(app) };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let server = Server::start(address, Keys::of_user(), app.clone()).map_err(|error| {
        Failure::new(
            FailureKind::InvalidRequest,
            format!("adb cannot use port {port}: {error}. Name another port."),
        )
    })?;
    Ok(Arc::new(WithAdb { app, server }))
}
