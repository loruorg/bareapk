//! Sync objects: places in the order of all work.

use std::sync::Arc;

use super::{Context, fail};
use crate::api::{Gl, Stop};
use crate::device::Fence;
use crate::gl;

pub struct Sync(pub Arc<dyn Fence>);

impl Context {
    pub(crate) fn fence_sync(&mut self, condition: u32, flags: u32) -> Gl<u64> {
        if condition != gl::SYNC_GPU_COMMANDS_COMPLETE {
            return fail(gl::INVALID_ENUM);
        }
        if flags != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let fence = self.device.fence();
        Ok(self.shared.syncs.lock().insert(Arc::new(Sync(fence))).into())
    }

    fn sync(&self, name: u64) -> Gl<Arc<Sync>> {
        let name = u32::try_from(name).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        self.shared.syncs.lock().get(name).ok_or(Stop::Error(gl::INVALID_VALUE))
    }

    pub(crate) fn is_sync(&self, name: u64) -> bool {
        self.sync(name).is_ok()
    }

    pub(crate) fn delete_sync(&mut self, name: u64) -> Gl<()> {
        if name == 0 {
            return Ok(());
        }
        self.sync(name)?;
        self.shared.syncs.lock().remove(name as u32);
        Ok(())
    }

    pub(crate) fn client_wait(&mut self, name: u64, flags: u32, nanos: u64) -> Gl<u32> {
        let sync = self.sync(name)?;
        if flags & !gl::SYNC_FLUSH_COMMANDS_BIT != 0 {
            return fail(gl::INVALID_VALUE);
        }
        if sync.0.wait(0) {
            return Ok(gl::ALREADY_SIGNALED);
        }
        self.device.flush();
        Ok(if nanos > 0 && sync.0.wait(nanos) { gl::CONDITION_SATISFIED } else { gl::TIMEOUT_EXPIRED })
    }

    pub(crate) fn server_wait(&mut self, name: u64, flags: u32, timeout: u64) -> Gl<()> {
        self.sync(name)?;
        // All work runs in one order, so there is nothing to wait for.
        if flags != 0 || timeout != u64::MAX { fail(gl::INVALID_VALUE) } else { Ok(()) }
    }

    pub(crate) fn sync_parameter(&self, name: u64, what: u32) -> Gl<i32> {
        let sync = self.sync(name)?;
        Ok(match what {
            gl::OBJECT_TYPE => gl::SYNC_FENCE,
            gl::SYNC_CONDITION => gl::SYNC_GPU_COMMANDS_COMPLETE,
            gl::SYNC_FLAGS => 0,
            gl::SYNC_STATUS => {
                if sync.0.wait(0) {
                    gl::SIGNALED
                } else {
                    gl::UNSIGNALED
                }
            }
            _ => return fail(gl::INVALID_ENUM),
        } as i32)
    }
}
