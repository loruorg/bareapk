package android.print;

import android.os.CancellationSignal;
import android.os.ParcelFileDescriptor;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.function.Consumer;

/** Saves a page as a file. The callbacks have constructors that only their own package can call, so apps do it like this. */
public final class PdfPrint {
    private PdfPrint() {
    }

    public static void write(PrintDocumentAdapter adapter, PrintAttributes paper, File file, Consumer<String> then) {
        adapter.onLayout(null, paper, null, new PrintDocumentAdapter.LayoutResultCallback() {
            @Override
            public void onLayoutFinished(PrintDocumentInfo info, boolean changed) {
                try {
                    int mode = ParcelFileDescriptor.MODE_CREATE | ParcelFileDescriptor.MODE_READ_WRITE;
                    adapter.onWrite(new PageRange[] {PageRange.ALL_PAGES}, ParcelFileDescriptor.open(file, mode),
                            new CancellationSignal(), new PrintDocumentAdapter.WriteResultCallback() {
                                @Override
                                public void onWriteFinished(PageRange[] pages) {
                                    then.accept("printed " + info.getName() + " " + start(file));
                                }

                                @Override
                                public void onWriteFailed(CharSequence error) {
                                    then.accept("print failed " + error);
                                }
                            });
                } catch (IOException e) {
                    then.accept("no file " + e);
                }
            }
        }, null);
    }

    private static String start(File file) {
        try {
            return new String(Files.readAllBytes(file.toPath()), 0, 5, StandardCharsets.US_ASCII);
        } catch (IOException e) {
            return e.toString();
        }
    }
}
