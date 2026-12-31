//! A build without TLS. Contexts and settings are there, because apps make them at their start, and no connection begins.

use rustls::client::ClientConnection;
use rustls::server::{Acceptor, ServerConnection};

use super::super::parties::Call;
use super::{HANDSHAKE_ERROR, Ssl};
use crate::{Env, Thrown};

const TEXT: &str = "this build of BareAPK has no TLS";

impl Ssl {
    pub(super) fn client(&self, env: &Env) -> Result<ClientConnection, Thrown> {
        Err(env.throw(HANDSHAKE_ERROR, TEXT))
    }

    pub(super) fn greet(
        &self,
        call: &Call<'_>,
        _: &mut Acceptor,
    ) -> Result<Option<ServerConnection>, Thrown> {
        Err(call.env.throw(HANDSHAKE_ERROR, TEXT))
    }
}
