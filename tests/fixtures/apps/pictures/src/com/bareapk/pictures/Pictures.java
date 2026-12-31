package com.bareapk.pictures;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.BlendMode;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ColorSpace;
import android.graphics.Gainmap;
import android.graphics.HardwareBufferRenderer;
import android.graphics.ImageDecoder;
import android.graphics.Matrix;
import android.graphics.Mesh;
import android.graphics.MeshSpecification;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PathMeasure;
import android.graphics.Picture;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Region;
import android.graphics.RenderNode;
import android.graphics.RuntimeShader;
import android.graphics.SurfaceTexture;
import android.graphics.pdf.PdfDocument;
import android.graphics.pdf.PdfRenderer;
import android.hardware.HardwareBuffer;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.renderscript.Allocation;
import android.renderscript.Element;
import android.renderscript.RenderScript;
import android.renderscript.ScriptIntrinsicBlur;
import android.renderscript.ScriptIntrinsicColorMatrix;
import android.util.Log;
import android.view.Surface;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

/** Draws into memory and logs what comes out. */
public class Pictures extends Activity {
    private interface Check {
        Object run() throws Exception;
    }

    private static void check(String name, Check check) {
        Object found;
        try {
            found = check.run();
        } catch (Throwable error) {
            found = error;
        }
        Log.i("Pictures", name + " " + found);
    }

    private static Bitmap blank(int size) {
        return Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
    }

    private static String at(Bitmap bitmap, int... places) {
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < places.length; i += 2) {
            out.append(i == 0 ? "" : " ").append(Integer.toHexString(bitmap.getPixel(places[i], places[i + 1])));
        }
        return out.toString();
    }

    private static byte[] file(Bitmap bitmap, Bitmap.CompressFormat format) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        bitmap.compress(format, 100, out);
        return out.toByteArray();
    }

    /** The old way to change pictures, which libraries still use. */
    @SuppressWarnings("deprecation")
    private String scripts() {
        Bitmap bitmap = blank(16);
        bitmap.eraseColor(Color.BLUE);
        Paint paint = new Paint();
        paint.setColor(Color.RED);
        new Canvas(bitmap).drawRect(0, 0, 8, 16, paint);
        RenderScript scripts = RenderScript.create(this);
        Allocation in = Allocation.createFromBitmap(scripts, bitmap);
        Allocation out = Allocation.createTyped(scripts, in.getType());
        ScriptIntrinsicBlur blur = ScriptIntrinsicBlur.create(scripts, Element.U8_4(scripts));
        blur.setRadius(5);
        blur.setInput(in);
        blur.forEach(out);
        Bitmap result = blank(16);
        out.copyTo(result);
        byte[] bytes = new byte[16 * 16 * 4];
        out.copyTo(bytes);
        // Its input has the pixels of the bitmap itself.
        ScriptIntrinsicColorMatrix gray = ScriptIntrinsicColorMatrix.create(scripts);
        gray.setGreyscale();
        gray.forEach(in, in);
        String found = at(result, 0, 0, 3, 8, 6, 8, 7, 8, 12, 3, 15, 15) + " " + (bytes[(8 * 16 + 6) * 4] & 0xff);
        scripts.destroy();
        return found + " " + at(bitmap, 0, 0, 15, 15);
    }

    private static String shapes() {
        Bitmap bitmap = blank(16);
        Canvas canvas = new Canvas(bitmap);
        Paint paint = new Paint();
        paint.setColor(0xff102030);
        canvas.drawRect(2, 2, 6, 6, paint);
        paint.setColor(0x80ff0000);
        canvas.save();
        canvas.translate(8, 0);
        canvas.clipRect(0, 0, 4, 4);
        canvas.drawPaint(paint);
        canvas.restore();
        paint.setBlendMode(BlendMode.CLEAR);
        canvas.drawPoint(3.5f, 3.5f, paint);
        return at(bitmap, 2, 2, 5, 5, 6, 6, 3, 3, 9, 1, 12, 1);
    }

    private static String states() {
        Bitmap bitmap = Bitmap.createBitmap(4, 3, Bitmap.Config.RGB_565);
        bitmap.recycle();
        Bitmap wide = Bitmap.createBitmap(1, 1, Bitmap.Config.RGBA_F16, true, ColorSpace.get(ColorSpace.Named.DISPLAY_P3));
        wide.eraseColor(Color.pack(0f, 1f, 0f, 1f, ColorSpace.get(ColorSpace.Named.DISPLAY_P3)));
        return bitmap.getConfig() + " " + bitmap.getWidth() + "x" + bitmap.getHeight() + " " + wide.getColor(0, 0).green()
                + " " + wide.asShared().isMutable();
    }

    private static String parts() throws Exception {
        Bitmap red = blank(64);
        red.eraseColor(Color.RED);
        byte[] bytes = file(red, Bitmap.CompressFormat.PNG);
        StringBuilder out = new StringBuilder();
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inSampleSize = 4;
        Bitmap small = BitmapFactory.decodeByteArray(bytes, 0, bytes.length, options);
        out.append(small.getWidth()).append(' ').append(options.outMimeType).append(' ').append(at(small, 3, 3));
        byte[] half = Arrays.copyOf(bytes, bytes.length - 30);
        ImageDecoder.Source source = ImageDecoder.createSource(ByteBuffer.wrap(half));
        ImageDecoder.decodeBitmap(source, (decoder, info, s) -> decoder.setOnPartialImageListener(error -> {
            out.append(" error ").append(error.getError());
            return true;
        }));
        try {
            ImageDecoder.decodeBitmap(source);
        } catch (ImageDecoder.DecodeException error) {
            out.append(" thrown ").append(error.getError());
        }
        return out.toString();
    }

    private static String gain() {
        Bitmap bitmap = blank(16);
        bitmap.eraseColor(Color.WHITE);
        Bitmap map = Bitmap.createBitmap(8, 8, Bitmap.Config.ALPHA_8);
        Gainmap gainmap = new Gainmap(map);
        gainmap.setRatioMax(4f, 4f, 4f);
        bitmap.setGainmap(gainmap);
        byte[] bytes = file(bitmap, Bitmap.CompressFormat.JPEG);
        Gainmap read = BitmapFactory.decodeByteArray(bytes, 0, bytes.length).getGainmap();
        return read.getGainmapContents().getWidth() + " " + read.getGainmapContents().getConfig() + " "
                + read.getRatioMax()[1];
    }

    private static String node() throws Exception {
        RenderNode node = new RenderNode("node");
        node.setPosition(0, 0, 8, 8);
        node.setTranslationX(4);
        Canvas canvas = node.beginRecording();
        canvas.drawColor(Color.BLUE);
        node.endRecording();
        HardwareBuffer buffer = HardwareBuffer.create(16, 8, HardwareBuffer.RGBA_8888, 1,
                HardwareBuffer.USAGE_GPU_COLOR_OUTPUT | HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE);
        int[] status = {-1};
        try (HardwareBufferRenderer renderer = new HardwareBufferRenderer(buffer)) {
            renderer.setContentRoot(node);
            renderer.obtainRenderRequest().draw(Runnable::run, result -> status[0] = result.getStatus());
        }
        Bitmap shown = Bitmap.wrapHardwareBuffer(buffer, null).copy(Bitmap.Config.ARGB_8888, false);
        return status[0] + " " + at(shown, 3, 4, 4, 4, 11, 4, 12, 4);
    }

    private static String programs() {
        RuntimeShader shader = new RuntimeShader("uniform float2 size; layout(color) uniform half4 tint;"
                + "half4 main(float2 p) { return p.x < size.x ? tint : half4(0, 0, 1, 1); }");
        shader.setFloatUniform("size", 4, 4);
        shader.setColorUniform("tint", Color.GREEN);
        Paint paint = new Paint();
        paint.setShader(shader);
        Bitmap bitmap = nodeBitmap(8, canvas -> canvas.drawPaint(paint));
        return at(bitmap, 1, 1, 6, 6);
    }

    private interface Drawing {
        void draw(Canvas canvas);
    }

    /** Only canvases with acceleration take programs. */
    private static Bitmap nodeBitmap(int size, Drawing drawing) {
        Picture picture = new Picture();
        drawing.draw(picture.beginRecording(size, size));
        picture.endRecording();
        return Bitmap.createBitmap(picture, size, size, Bitmap.Config.HARDWARE).copy(Bitmap.Config.ARGB_8888, false);
    }

    private static String mesh() {
        MeshSpecification.Attribute[] attributes = {
            new MeshSpecification.Attribute(MeshSpecification.TYPE_FLOAT2, 0, "place"),
            new MeshSpecification.Attribute(MeshSpecification.TYPE_UBYTE4, 8, "tint"),
        };
        MeshSpecification.Varying[] varyings = {new MeshSpecification.Varying(MeshSpecification.TYPE_FLOAT4, "tint")};
        MeshSpecification specification = MeshSpecification.make(attributes, 12, varyings,
                "uniform float2 move; Varyings main(const Attributes a) { Varyings v; v.position = a.place + move;"
                        + "v.tint = a.tint; return v; }",
                "float2 main(const Varyings v, out half4 color) { color = v.tint; return v.position; }");
        ByteBuffer corners = ByteBuffer.allocateDirect(4 * 12).order(ByteOrder.nativeOrder());
        for (int i = 0; i < 4; i++) {
            corners.putFloat(i % 2 * 4).putFloat(i / 2 * 4).put((byte) 0).put((byte) 255).put((byte) 0).put((byte) 255);
        }
        corners.rewind();
        Mesh mesh = new Mesh(specification, Mesh.TRIANGLE_STRIP, corners, 4, new RectF(0, 0, 8, 8));
        mesh.setFloatUniform("move", 2, 0);
        Bitmap bitmap = Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888);
        RenderNode node = new RenderNode("mesh");
        node.setPosition(0, 0, 8, 8);
        node.beginRecording().drawMesh(mesh, BlendMode.DST, new Paint());
        node.endRecording();
        HardwareBuffer buffer = HardwareBuffer.create(8, 8, HardwareBuffer.RGBA_8888, 1,
                HardwareBuffer.USAGE_GPU_COLOR_OUTPUT | HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE);
        try (HardwareBufferRenderer renderer = new HardwareBufferRenderer(buffer)) {
            renderer.setContentRoot(node);
            renderer.obtainRenderRequest().draw(Runnable::run, result -> { });
        }
        bitmap = Bitmap.wrapHardwareBuffer(buffer, null).copy(Bitmap.Config.ARGB_8888, false);
        String wrong;
        try {
            mesh.setFloatUniform("nothing", 1);
            wrong = "no error";
        } catch (IllegalArgumentException error) {
            wrong = error.getMessage();
        }
        return at(bitmap, 1, 1, 2, 1, 5, 3, 6, 3) + " " + wrong;
    }

    private static String geometry() {
        Path path = new Path();
        path.addRect(0, 0, 10, 20, Path.Direction.CW);
        PathMeasure measure = new PathMeasure(path, true);
        float[] place = new float[2];
        measure.getPosTan(15, place, null);
        Path other = new Path();
        other.addRect(5, 5, 30, 10, Path.Direction.CW);
        path.op(other, Path.Op.INTERSECT);
        RectF bounds = new RectF();
        path.computeBounds(bounds, true);
        Region region = new Region(0, 0, 10, 10);
        region.op(5, 5, 15, 15, Region.Op.XOR);
        Matrix matrix = new Matrix();
        matrix.setRotate(90, 5, 5);
        float[] point = {10, 5};
        matrix.mapPoints(point);
        return measure.getLength() + " " + place[0] + "," + place[1] + " " + bounds.toShortString() + " "
                + region.contains(7, 7) + region.contains(2, 2) + " " + Math.round(point[0]) + "," + Math.round(point[1]);
    }

    private static String surface() {
        SurfaceTexture texture = new SurfaceTexture(false);
        texture.setDefaultBufferSize(6, 4);
        Surface surface = new Surface(texture);
        String sizes = "";
        for (int i = 0; i < 3; i++) {
            Canvas canvas = surface.lockCanvas(null);
            canvas.drawColor(Color.RED);
            sizes += canvas.getWidth() + "x" + canvas.getHeight() + " ";
            surface.unlockCanvasAndPost(canvas);
        }
        boolean before = surface.isValid();
        surface.release();
        return sizes + before + " " + surface.isValid();
    }

    private String paper() throws Exception {
        File file = new File(getCacheDir(), "paper.pdf");
        PdfDocument document = new PdfDocument();
        for (int i = 1; i <= 2; i++) {
            PdfDocument.Page page = document.startPage(
                    new PdfDocument.PageInfo.Builder(100, 50, i).setContentRect(new Rect(10, 10, 90, 40)).create());
            page.getCanvas().drawColor(i == 1 ? Color.RED : Color.BLUE);
            document.finishPage(page);
        }
        try (FileOutputStream out = new FileOutputStream(file)) {
            document.writeTo(out);
        }
        document.close();
        try (PdfRenderer renderer =
                        new PdfRenderer(ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY));
                PdfRenderer.Page page = renderer.openPage(1)) {
            Bitmap bitmap = Bitmap.createBitmap(200, 100, Bitmap.Config.ARGB_8888);
            page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY);
            return renderer.getPageCount() + " " + page.getWidth() + "x" + page.getHeight() + " "
                    + at(bitmap, 10, 50, 100, 50, 190, 50);
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        check("shapes", Pictures::shapes);
        check("states", Pictures::states);
        check("parts", Pictures::parts);
        check("gain", Pictures::gain);
        check("node", Pictures::node);
        check("programs", Pictures::programs);
        check("mesh", Pictures::mesh);
        check("geometry", Pictures::geometry);
        check("paper", this::paper);
        check("surface", Pictures::surface);
        check("scripts", this::scripts);
    }
}
