//! Every picture that Windows puts on the screen, with its time, as programs that record the desktop get them.

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use windows::Win32::Foundation::{HMODULE, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::{Error, Interface as _, Result};

use super::time_of;
use crate::Shot;

/// How long it waits for a picture before it looks whether anybody still wants the film.
const PATIENCE: u32 = 200;

pub struct Film {
    shots: Arc<Mutex<Vec<Shot>>>,
    over: Arc<AtomicBool>,
}

impl Film {
    /// Films a part of the desktop that lies on one screen.
    pub fn start(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        let part = RECT { left, top, right, bottom };
        let (shots, over) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        let (own, end) = (Arc::clone(&shots), Arc::clone(&over));
        std::thread::spawn(move || {
            if let Err(error) = record(part, &own, &end) {
                eprintln!("Windows gives no film: {error}");
            }
        });
        Self { shots, over }
    }

    /// The pictures since the last call.
    pub fn take(&self) -> Vec<Shot> {
        std::mem::take(&mut *self.shots.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
    }
}

/// The screen with this point, the graphics card that it belongs to, and its corner on the desktop.
fn screen(at: POINT) -> Result<(IDXGIAdapter1, IDXGIOutput1, POINT)> {
    // SAFETY: the functions give objects that count who has them, and an error when there is none.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for card in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
            for output in (0..).map_while(|i| card.EnumOutputs(i).ok()) {
                let place = output.GetDesc()?.DesktopCoordinates;
                if (place.left..place.right).contains(&at.x) && (place.top..place.bottom).contains(&at.y) {
                    return Ok((card, output.cast()?, POINT { x: place.left, y: place.top }));
                }
            }
        }
    }
    Err(Error::from(DXGI_ERROR_NOT_FOUND))
}

struct Camera {
    context: ID3D11DeviceContext,
    film: IDXGIOutputDuplication,
    /// Memory for one picture that the processor can read.
    copy: ID3D11Texture2D,
    /// The filmed part of the screen.
    part: D3D11_BOX,
}

impl Camera {
    fn new(part: RECT) -> Result<Self> {
        let (card, output, corner) = screen(POINT { x: part.left, y: part.top })?;
        let along = |at: i32, start: i32| (at - start).max(0) as u32;
        let part = D3D11_BOX {
            left: along(part.left, corner.x),
            top: along(part.top, corner.y),
            front: 0,
            right: along(part.right, corner.x),
            bottom: along(part.bottom, corner.y),
            back: 1,
        };
        let description = D3D11_TEXTURE2D_DESC {
            Width: part.right - part.left,
            Height: part.bottom - part.top,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let (mut device, mut context, mut copy) = (None::<ID3D11Device>, None, None);
        // SAFETY: all places for answers are valid, and the description lives during the call.
        unsafe {
            D3D11CreateDevice(
                &card,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let missing = || Error::from(DXGI_ERROR_NOT_FOUND);
            let device = device.ok_or_else(missing)?;
            device.CreateTexture2D(&description, None, Some(&mut copy))?;
            let film = output.DuplicateOutput(&device)?;
            Ok(Self { context: context.ok_or_else(missing)?, film, copy: copy.ok_or_else(missing)?, part })
        }
    }

    /// The next picture, or None when nothing has changed for a while.
    fn next(&self) -> Result<Option<Shot>> {
        let (mut info, mut picture) = (DXGI_OUTDUPL_FRAME_INFO::default(), None::<IDXGIResource>);
        // SAFETY: both places for the answers are valid.
        match unsafe { self.film.AcquireNextFrame(PATIENCE, &mut info, &mut picture) } {
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            answer => answer?,
        }
        // Without a time only the pointer has moved.
        let shot = match picture.filter(|_| info.LastPresentTime != 0) {
            Some(picture) => Some(self.read(&picture, time_of(info.LastPresentTime))?),
            None => None,
        };
        // SAFETY: a picture was taken, and nobody uses it after this.
        unsafe { self.film.ReleaseFrame() }?;
        Ok(shot)
    }

    fn read(&self, picture: &IDXGIResource, at: Duration) -> Result<Shot> {
        let picture: ID3D11Texture2D = picture.cast()?;
        let (width, height) = (self.part.right - self.part.left, self.part.bottom - self.part.top);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both textures have the same format and belong to the same device, and the function cuts a part that is too
        // large. The memory has `height` rows of `RowPitch` bytes until `Unmap`.
        unsafe {
            self.context.CopySubresourceRegion(&self.copy, 0, 0, 0, 0, &picture, 0, Some(&self.part));
            self.context.Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let bytes =
                std::slice::from_raw_parts(map.pData.cast::<u8>(), map.RowPitch as usize * height as usize);
            let shot = Shot::new(at, bytes, (width, height, map.RowPitch));
            self.context.Unmap(&self.copy, 0);
            Ok(shot)
        }
    }
}

fn record(part: RECT, shots: &Mutex<Vec<Shot>>, over: &AtomicBool) -> Result<()> {
    let camera = Camera::new(part)?;
    while !over.load(Ordering::Relaxed) {
        if let Some(shot) = camera.next()? {
            shots.lock().unwrap_or_else(PoisonError::into_inner).push(shot);
        }
    }
    Ok(())
}
