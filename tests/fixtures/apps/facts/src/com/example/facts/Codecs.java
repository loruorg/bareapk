package com.example.facts;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecInfo.VideoCapabilities;
import android.media.MediaCodecList;
import java.io.IOException;
import java.util.Arrays;
import java.util.List;
import java.util.stream.Collectors;

/** The codecs: the list, and which one the phone takes for a type. */
final class Codecs {
    private static final String LIST = "MediaCodecList";
    private static final String[] TYPES = {"video/avc", "video/hevc", "video/x-vnd.on2.vp9", "video/av01", "audio/mp4a-latm", "audio/opus"};

    private Codecs() {}

    static void ask(Table table) {
        List<MediaCodecInfo> all = Arrays.asList(new MediaCodecList(MediaCodecList.ALL_CODECS).getCodecInfos());
        List<MediaCodecInfo> usual = Arrays.asList(new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos());
        table.ask("codecs.names", LIST, () -> all.stream().filter(one -> !one.isAlias()).map(MediaCodecInfo::getName)
                .collect(Collectors.joining(", ")));
        table.ask("codecs.aliases", LIST, () -> Saved.sorted(all.stream().filter(MediaCodecInfo::isAlias).map(MediaCodecInfo::getName)
                .collect(Collectors.toList())));
        for (MediaCodecInfo one : all) {
            if (one.isAlias()) {
                continue;
            }
            String fact = "codecs." + one.getName();
            table.ask(fact + ".types", LIST, () -> String.join(",", one.getSupportedTypes()));
            table.ask(fact + ".is_encoder", LIST, one::isEncoder);
            table.ask(fact + ".is_hardware", LIST, one::isHardwareAccelerated);
            VideoCapabilities video = one.getCapabilitiesForType(one.getSupportedTypes()[0]).getVideoCapabilities();
            if (video != null) {
                int width = video.getSupportedWidths().getUpper();
                table.ask(fact + ".size", LIST, () -> width + "x" + video.getSupportedHeights().getUpper());
                // A picture can have another limit as a whole. A codec for upright pictures too has the same limit for both sides.
                table.ask(fact + ".widest", LIST, () -> width + "x" + video.getSupportedHeightsFor(width).getUpper());
            }
        }
        for (String type : TYPES) {
            for (boolean isEncoder : new boolean[] {false, true}) {
                String fact = "codec for " + type + (isEncoder ? ", encoder" : ", decoder");
                table.ask(fact, LIST, () -> first(usual, type, isEncoder));
                table.ask(fact, "MediaCodec", () -> made(type, isEncoder));
                table.ask(fact, "AMediaCodec", () -> Machine.codec(type, isEncoder));
            }
        }
    }

    private static String first(List<MediaCodecInfo> all, String type, boolean isEncoder) {
        return all.stream().filter(one -> one.isEncoder() == isEncoder && Arrays.asList(one.getSupportedTypes()).contains(type))
                .map(MediaCodecInfo::getName).findFirst().orElse(null);
    }

    private static String made(String type, boolean isEncoder) throws IOException {
        MediaCodec codec = isEncoder ? MediaCodec.createEncoderByType(type) : MediaCodec.createDecoderByType(type);
        try {
            return codec.getName();
        } finally {
            codec.release();
        }
    }
}
