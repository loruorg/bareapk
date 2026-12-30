package com.bareapk.paper;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.pdf.PdfDocument;
import android.graphics.pdf.PdfRenderer;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.ParcelFileDescriptor;
import android.print.PageRange;
import android.print.PrintAttributes;
import android.print.PrintDocumentAdapter;
import android.print.PrintDocumentInfo;
import android.print.PrintJob;
import android.print.PrintManager;
import android.print.pdf.PrintedPdfDocument;
import android.util.Log;
import java.io.File;
import java.io.FileOutputStream;

/** Prints a document with two pages. */
public class Paper extends Activity {
    private PrintJob job;

    private static void log(String text) {
        Log.i("Paper", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        print("Report");
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        print("Second");
    }

    private void print(String name) {
        PrintAttributes wanted = new PrintAttributes.Builder().setMediaSize(PrintAttributes.MediaSize.ISO_A5).build();
        job = getSystemService(PrintManager.class).print(name, new Document(), wanted);
        log("job " + job.getInfo().getLabel() + " " + job.getInfo().getAttributes().getMediaSize().getId());
    }

    /** What is in the file that the print screen saved. */
    private void look() {
        File file = new File("/sdcard/Report.pdf");
        try (ParcelFileDescriptor in = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY);
                PdfRenderer pdf = new PdfRenderer(in);
                PdfRenderer.Page page = pdf.openPage(0)) {
            log("pages " + pdf.getPageCount() + " " + page.getWidth() + " " + page.getHeight());
        } catch (Exception e) {
            log("failed " + Log.getStackTraceString(e));
        }
    }

    private class Document extends PrintDocumentAdapter {
        private PrintAttributes attributes;

        @Override
        public void onStart() {
            log("start");
        }

        @Override
        public void onLayout(PrintAttributes before, PrintAttributes now, CancellationSignal cancel,
                LayoutResultCallback callback, Bundle extras) {
            attributes = now;
            log("layout " + now.getMediaSize().getId() + " " + now.getMediaSize().isPortrait());
            callback.onLayoutFinished(new PrintDocumentInfo.Builder("report.pdf").setPageCount(2).build(), true);
        }

        @Override
        public void onWrite(PageRange[] pages, ParcelFileDescriptor to, CancellationSignal cancel,
                WriteResultCallback callback) {
            PrintedPdfDocument document = new PrintedPdfDocument(Paper.this, attributes);
            for (int number = 0; number < 2; number++) {
                PdfDocument.Page page = document.startPage(number);
                Paint paint = new Paint();
                paint.setColor(Color.RED);
                page.getCanvas().drawRect(10, 10, 100, 100, paint);
                document.finishPage(page);
            }
            try (FileOutputStream out = new FileOutputStream(to.getFileDescriptor())) {
                document.writeTo(out);
                log("wrote " + PageRange.ALL_PAGES.equals(pages[0]));
                callback.onWriteFinished(pages);
            } catch (Exception e) {
                callback.onWriteFailed(e.toString());
            } finally {
                document.close();
            }
        }

        @Override
        public void onFinish() {
            log("finish " + job.isCompleted() + " " + job.isCancelled());
            if (job.isCompleted()) {
                look();
            }
        }
    }
}
