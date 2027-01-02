package com.bareapk.lenses;

import android.app.Activity;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.ImageFormat;
import android.graphics.Rect;
import android.graphics.SurfaceTexture;
import android.hardware.Camera;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.CaptureResult;
import android.hardware.camera2.TotalCaptureResult;
import android.hardware.camera2.params.MeteringRectangle;
import android.hardware.camera2.params.OutputConfiguration;
import android.hardware.camera2.params.SessionConfiguration;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.CamcorderProfile;
import android.media.ExifInterface;
import android.media.Image;
import android.media.ImageReader;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaMetadataRetriever;
import android.media.MediaRecorder;
import android.media.SoundPool;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.Log;
import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.text.ParseException;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Date;
import java.util.List;
import java.util.Locale;

/** Lists the cameras of its phone and takes pictures with the new interface and with the old one. */
public class Lenses extends Activity {
    private Handler handler;
    private CameraManager manager;
    private CameraDevice device;
    private ImageReader frames;
    private ImageReader files;
    private boolean seen;
    private CameraCaptureSession first;
    /** The camera was open before. */
    private boolean again;
    /** What the system has said about the cameras and their lamps. */
    private final List<String> heard = new ArrayList<>();

    static {
        System.loadLibrary("lenses");
    }

    private static native String shoot();

    private static void log(String text) {
        Log.i("Lenses", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        HandlerThread thread = new HandlerThread("lenses");
        thread.start();
        handler = new Handler(thread.getLooper());
        manager = getSystemService(CameraManager.class);
        handler.post(() -> {
            try {
                list();
                log("extensions " + manager.getCameraExtensionCharacteristics("0").getSupportedExtensions());
                listen();
                manager.setTorchMode("0", true);
                open();
            } catch (Exception e) {
                log("failed " + e);
            }
        });
    }

    private void list() throws Exception {
        PackageManager packages = getPackageManager();
        log("features " + packages.hasSystemFeature(PackageManager.FEATURE_CAMERA) + ' '
                + packages.hasSystemFeature(PackageManager.FEATURE_CAMERA_FRONT) + ' '
                + packages.hasSystemFeature(PackageManager.FEATURE_CAMERA_FLASH));
        for (String id : manager.getCameraIdList()) {
            CameraCharacteristics c = manager.getCameraCharacteristics(id);
            log("camera " + id + " facing " + c.get(CameraCharacteristics.LENS_FACING) + " turned "
                    + c.get(CameraCharacteristics.SENSOR_ORIENTATION) + " level "
                    + c.get(CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL) + " flash "
                    + c.get(CameraCharacteristics.FLASH_INFO_AVAILABLE));
            log("sensor " + c.get(CameraCharacteristics.SENSOR_INFO_PIXEL_ARRAY_SIZE) + ' '
                    + c.get(CameraCharacteristics.SENSOR_INFO_PHYSICAL_SIZE) + " lens "
                    + Arrays.toString(c.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS)) + ' '
                    + Arrays.toString(c.get(CameraCharacteristics.LENS_INFO_AVAILABLE_APERTURES)));
            StreamConfigurationMap map = c.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            log("sizes " + map.getOutputSizes(ImageFormat.JPEG)[0] + ' '
                    + Arrays.asList(map.getOutputSizes(SurfaceTexture.class)).contains(new android.util.Size(1280, 720)) + " keys "
                    + (c.getAvailableCaptureRequestKeys().size() > 30));
        }
        for (int i = 0; i < Camera.getNumberOfCameras(); i++) {
            Camera.CameraInfo info = new Camera.CameraInfo();
            Camera.getCameraInfo(i, info);
            log("old camera " + i + " facing " + info.facing + " turned " + info.orientation);
        }
    }

    private void listen() {
        manager.registerAvailabilityCallback(new CameraManager.AvailabilityCallback() {
            @Override
            public void onCameraAvailable(String id) {
                heard.add("free " + id);
            }

            @Override
            public void onCameraUnavailable(String id) {
                heard.add("used " + id);
                if (id.equals("1")) {
                    gone();
                }
            }
        }, handler);
        manager.registerTorchCallback(new CameraManager.TorchCallback() {
            @Override
            public void onTorchModeChanged(String id, boolean on) {
                heard.add("lamp " + id + ' ' + on);
            }

            @Override
            public void onTorchModeUnavailable(String id) {
                heard.add("no lamp " + id);
            }
        }, handler);
    }

    /** Somebody has changed the phone while the app runs. */
    private void gone() {
        try {
            log("left " + Arrays.toString(manager.getCameraIdList()) + ' ' + Camera.getNumberOfCameras());
            log("machine code: " + shoot());
            leaveOpen();
        } catch (Exception e) {
            log("failed " + e);
        }
    }

    /** An app can end while its camera works. Nothing of the camera may stay then. */
    private void leaveOpen() throws Exception {
        frames = ImageReader.newInstance(640, 480, ImageFormat.YUV_420_888, 3);
        frames.setOnImageAvailableListener(reader -> {
            Image image = reader.acquireLatestImage();
            if (image != null) {
                image.close();
                runOnUiThread(this::finish);
            }
        }, handler);
        manager.openCamera("0", new CameraDevice.StateCallback() {
            @Override
            public void onOpened(CameraDevice opened) {
                device = opened;
                try {
                    opened.createCaptureSession(Arrays.asList(frames.getSurface()), new CameraCaptureSession.StateCallback() {
                        @Override
                        public void onConfigured(CameraCaptureSession session) {
                            try {
                                CaptureRequest.Builder request = opened.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                                request.addTarget(frames.getSurface());
                                session.setRepeatingRequest(request.build(), null, handler);
                            } catch (Exception e) {
                                log("no last picture " + e);
                            }
                        }

                        @Override
                        public void onConfigureFailed(CameraCaptureSession session) {
                            log("not configured");
                        }
                    }, handler);
                } catch (Exception e) {
                    log("no last session " + e);
                }
            }

            @Override
            public void onDisconnected(CameraDevice gone) {
                log("disconnected");
            }

            @Override
            public void onError(CameraDevice broken, int error) {
                log("error " + error);
            }
        }, handler);
    }

    private void open() throws Exception {
        manager.openCamera("0", new CameraDevice.StateCallback() {
            @Override
            public void onOpened(CameraDevice opened) {
                device = opened;
                log("open " + opened.getId());
                if (again) {
                    opened.close();
                    return;
                }
                try {
                    configure();
                } catch (Exception e) {
                    log("failed " + e);
                }
            }

            @Override
            public void onDisconnected(CameraDevice gone) {
                log("disconnected");
            }

            @Override
            public void onError(CameraDevice broken, int error) {
                log("error " + error);
            }

            @Override
            public void onClosed(CameraDevice closed) {
                log("closed");
                if (again) {
                    click();
                    return;
                }
                again = true;
                try {
                    open();
                } catch (Exception e) {
                    log("failed " + e);
                }
            }
        }, handler);
    }

    private void configure() throws Exception {
        frames = ImageReader.newInstance(640, 480, ImageFormat.YUV_420_888, 3);
        files = ImageReader.newInstance(640, 480, ImageFormat.JPEG, 2);
        frames.setOnImageAvailableListener(reader -> {
            try (Image image = reader.acquireLatestImage()) {
                if (image != null && !seen) {
                    seen = true;
                    log("frame " + image.getWidth() + 'x' + image.getHeight() + " planes " + image.getPlanes().length);
                }
            }
        }, handler);
        files.setOnImageAvailableListener(reader -> {
            try (Image image = reader.acquireNextImage()) {
                ByteBuffer bytes = image.getPlanes()[0].getBuffer();
                byte[] file = new byte[bytes.remaining()];
                bytes.get(file);
                picture("file", file);
                filmOfSurface();
            } catch (Exception e) {
                log("failed " + e);
            }
        }, handler);
        List<OutputConfiguration> outputs =
                Arrays.asList(new OutputConfiguration(frames.getSurface()), new OutputConfiguration(files.getSurface()));
        device.createCaptureSession(
                new SessionConfiguration(SessionConfiguration.SESSION_REGULAR, outputs, handler::post, new CameraCaptureSession.StateCallback() {
                    @Override
                    public void onConfigured(CameraCaptureSession session) {
                        log("configured");
                        try {
                            preview(session);
                        } catch (Exception e) {
                            log("failed " + e);
                        }
                    }

                    @Override
                    public void onConfigureFailed(CameraCaptureSession session) {
                        log("not configured");
                    }
                }));
    }

    private void preview(CameraCaptureSession session) throws Exception {
        first = session;
        CaptureRequest.Builder request = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
        request.addTarget(frames.getSurface());
        MeteringRectangle[] part = {new MeteringRectangle(1000, 1000, 400, 300, MeteringRectangle.METERING_WEIGHT_MAX)};
        request.set(CaptureRequest.CONTROL_AF_REGIONS, part);
        request.set(CaptureRequest.CONTROL_AE_REGIONS, part);
        request.set(CaptureRequest.CONTROL_AWB_REGIONS, part);
        request.set(CaptureRequest.SCALER_CROP_REGION, new Rect(1020, 768, 3060, 2304));
        session.setRepeatingRequest(request.build(), new CameraCaptureSession.CaptureCallback() {
            private boolean told;

            @Override
            public void onCaptureCompleted(CameraCaptureSession s, CaptureRequest r, TotalCaptureResult result) {
                // The picture comes before its description.
                if (told || !seen) {
                    return;
                }
                told = true;
                log("parts " + Arrays.toString(result.get(CaptureResult.CONTROL_AF_REGIONS)) + ' '
                        + result.get(CaptureResult.CONTROL_AE_REGIONS).length + ' ' + result.get(CaptureResult.SCALER_CROP_REGION));
                log("focus " + result.get(CaptureResult.CONTROL_AF_STATE) + " light " + result.get(CaptureResult.CONTROL_AE_STATE) + " time "
                        + (result.get(CaptureResult.SENSOR_TIMESTAMP) > 0));
                try {
                    s.stopRepeating();
                    CaptureRequest.Builder still = device.createCaptureRequest(CameraDevice.TEMPLATE_STILL_CAPTURE);
                    still.addTarget(files.getSurface());
                    still.set(CaptureRequest.JPEG_ORIENTATION, 90);
                    s.capture(still.build(), null, handler);
                } catch (Exception e) {
                    log("failed " + e);
                }
            }
        }, handler);
    }

    /** The wall is light, the floor is dark, and the window on the left is blue. */
    private static void picture(String name, byte[] file) {
        picture(name, BitmapFactory.decodeByteArray(file, 0, file.length));
        try {
            ExifInterface facts = new ExifInterface(new ByteArrayInputStream(file));
            Date taken = new SimpleDateFormat("yyyy:MM:dd HH:mm:ssXXX", Locale.ROOT).parse(
                    facts.getAttribute(ExifInterface.TAG_DATETIME_ORIGINAL) + facts.getAttribute(ExifInterface.TAG_OFFSET_TIME_ORIGINAL));
            log(name + " by " + Build.MANUFACTURER.equals(facts.getAttribute(ExifInterface.TAG_MAKE)) + ' '
                    + Build.MODEL.equals(facts.getAttribute(ExifInterface.TAG_MODEL)) + " turned "
                    + facts.getAttribute(ExifInterface.TAG_ORIENTATION) + " f " + facts.getAttribute(ExifInterface.TAG_F_NUMBER) + " iso "
                    + facts.getAttribute(ExifInterface.TAG_ISO_SPEED_RATINGS) + " for "
                    + facts.getAttribute(ExifInterface.TAG_EXPOSURE_TIME) + " small " + facts.hasThumbnail() + " now "
                    + (Math.abs(taken.getTime() - System.currentTimeMillis()) < 60_000));
        } catch (IOException | ParseException e) {
            log("no facts " + e);
        }
    }

    private static void picture(String name, Bitmap b) {
        int w = b.getWidth();
        int h = b.getHeight();
        int window = b.getPixel(w / 4, h * 3 / 10);
        log(name + ' ' + w + 'x' + h + " wall " + (b.getPixel(w - 20, 20) >> 16 & 255) / 32 + " floor "
                + (b.getPixel(w - 20, h - 20) >> 16 & 255) / 32 + " blue " + ((window & 255) > (window >> 16 & 255) + 50));
    }

    /** A phone has the sounds that `MediaActionSound` plays. */
    private void click() {
        SoundPool pool = new SoundPool.Builder().build();
        pool.setOnLoadCompleteListener((same, id, status) -> {
            log("click " + id + ' ' + status);
            same.release();
            old();
        });
        log("sounds " + pool.load("/product/media/audio/ui/camera_click.ogg", 1));
    }

    private void old() {
        log("heard " + heard);
        try {
            Camera camera = Camera.open(0);
            Camera.Parameters p = camera.getParameters();
            p.setPreviewSize(640, 480);
            p.setPictureSize(1280, 960);
            p.setRotation(90);
            camera.setParameters(p);
            log("old sizes " + camera.getParameters().getSupportedPictureSizes().get(0).width + ' ' + p.getFocusMode() + ' '
                    + p.getSupportedFlashModes());
            camera.setPreviewTexture(new SurfaceTexture(0));
            camera.setOneShotPreviewCallback((data, c) -> {
                log("old frame " + data.length);
                c.autoFocus((sharp, same) -> {
                    log("old focus " + sharp);
                    same.takePicture(() -> log("shutter"), null, (file, again) -> {
                        picture("old file", file);
                        film(again);
                        watch(again);
                    });
                });
            });
            camera.startPreview();
        } catch (Exception e) {
            log("failed " + e);
        }
    }

    /** A film through a surface, in a new session that begins while the preview of the old one runs. */
    private void filmOfSurface() throws Exception {
        File file = new File(getFilesDir(), "surface.mp4");
        MediaRecorder recorder = new MediaRecorder(this);
        recorder.setAudioSource(MediaRecorder.AudioSource.MIC);
        recorder.setVideoSource(MediaRecorder.VideoSource.SURFACE);
        recorder.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4);
        recorder.setAudioEncoder(MediaRecorder.AudioEncoder.AAC);
        recorder.setAudioSamplingRate(44100);
        recorder.setVideoEncoder(MediaRecorder.VideoEncoder.H264);
        recorder.setVideoSize(1920, 1080);
        recorder.setVideoEncodingBitRate(8_000_000);
        recorder.setOrientationHint(90);
        recorder.setOutputFile(file);
        recorder.prepare();
        CaptureRequest.Builder preview = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
        preview.addTarget(frames.getSurface());
        first.setRepeatingRequest(preview.build(), null, handler);
        SystemClock.sleep(200);
        device.createCaptureSession(new SessionConfiguration(SessionConfiguration.SESSION_REGULAR,
                Arrays.asList(new OutputConfiguration(recorder.getSurface())), handler::post, new CameraCaptureSession.StateCallback() {
                    @Override
                    public void onConfigured(CameraCaptureSession session) {
                        try {
                            CaptureRequest.Builder request = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD);
                            request.addTarget(recorder.getSurface());
                            session.setRepeatingRequest(request.build(), null, handler);
                            recorder.start();
                        } catch (Exception e) {
                            log("no film " + e);
                        }
                        handler.postDelayed(() -> {
                            recorder.stop();
                            recorder.release();
                            read(file);
                            hear(file);
                            device.close();
                        }, 1000);
                    }

                    @Override
                    public void onConfigureFailed(CameraCaptureSession session) {
                        log("not configured");
                    }
                }));
    }

    /** The sound of a film goes on while its large pictures go through the encoder. */
    private static void hear(File file) {
        MediaExtractor parts = new MediaExtractor();
        try {
            parts.setDataSource(file.getPath());
            for (int n = 0; n < parts.getTrackCount(); n++) {
                MediaFormat format = parts.getTrackFormat(n);
                if (!format.getString(MediaFormat.KEY_MIME).startsWith("audio/")) continue;
                log("film with sound, long " + (format.getLong(MediaFormat.KEY_DURATION) > 700_000));
            }
        } catch (IOException e) {
            log("no sound " + e);
        }
        parts.release();
    }

    private static void read(File file) {
        try (MediaMetadataRetriever facts = new MediaMetadataRetriever()) {
            facts.setDataSource(file.getPath());
            log("film " + facts.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH) + 'x'
                    + facts.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT) + " turned "
                    + facts.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION) + " long "
                    + (Integer.parseInt(facts.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)) > 500));
            picture("film", facts.getFrameAtTime(0));
        } catch (Exception e) {
            log("no film " + e);
        }
    }

    /** A second of a film, which a player has to turn. */
    private void film(Camera camera) {
        CamcorderProfile p = CamcorderProfile.get(0, CamcorderProfile.QUALITY_480P);
        log("qualities " + CamcorderProfile.hasProfile(0, CamcorderProfile.QUALITY_1080P) + ' '
                + CamcorderProfile.hasProfile(7, CamcorderProfile.QUALITY_LOW) + ' ' + p.videoFrameWidth + 'x' + p.videoFrameHeight + ' '
                + CamcorderProfile.getAll("0", CamcorderProfile.QUALITY_HIGH).getVideoProfiles().get(0).getWidth());
        File file = new File(getFilesDir(), "film.mp4");
        MediaRecorder recorder = new MediaRecorder(this);
        try {
            // The recorder begins the preview, as many apps expect.
            camera.unlock();
            recorder.setCamera(camera);
            recorder.setVideoSource(MediaRecorder.VideoSource.CAMERA);
            recorder.setOutputFormat(p.fileFormat);
            recorder.setVideoEncoder(p.videoCodec);
            recorder.setVideoSize(p.videoFrameWidth, p.videoFrameHeight);
            recorder.setVideoFrameRate(p.videoFrameRate);
            recorder.setVideoEncodingBitRate(p.videoBitRate);
            recorder.setOrientationHint(90);
            recorder.setOutputFile(file);
            recorder.prepare();
            recorder.start();
            SystemClock.sleep(1000);
            recorder.stop();
            camera.reconnect();
        } catch (Exception e) {
            log("no film " + e);
        }
        recorder.release();
        read(file);
    }

    /** Waits until the camera, which stays open, sees a film of one strong color. The room has none in its middle. */
    private void watch(Camera camera) {
        camera.setPreviewCallback((data, same) -> {
            int middle = 640 * 480 + 640 * 120 + 320;
            int red = data[middle] & 255;
            int blue = data[middle + 1] & 255;
            if (data.length == 460800 && Math.max(red, blue) > 200) {
                same.setPreviewCallback(null);
                same.release();
                log("film");
            }
        });
        camera.startPreview();
        log("watches");
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        log("end");
    }
}
