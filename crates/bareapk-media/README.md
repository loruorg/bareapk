# bareapk-media

Reads, plays, records and writes media files, in pure Rust. BareAPK uses it for the media classes of Android.

| | Reads | Writes |
|---|---|---|
| Files | MP4, 3GP, MKV, WebM, MPEG-TS, HLS, Ogg, MP3, AAC, FLAC, WAV, AMR, MIDI | MP4, 3GP, WebM, Ogg |
| Sound | AAC (LC, HE), MP3, Vorbis, Opus, FLAC, AMR-NB, AMR-WB, PCM | AAC-LC, Opus, AMR-NB |
| Pictures | H.264, H.265, VP8, VP9, AV1 | H.264 (baseline) |

Pictures come out with 8 bits per sample, also those of files with 10 bits. A MIDI file has only notes, which a small
synthesizer plays.

- `container::open` reads a file and gives the packets of each stream. `container::write` writes one.
- `player::Player` plays a file. The pictures follow the clock of the sound.
- `coder::Coder` turns packets into sound and pictures on its own thread, or the other way round.
- `mixer::Mixer` plays many tracks at once. It has a volume for each group of tracks, an equalizer and a reverb for each
  audio session, and other speeds without another pitch. Its thread runs only while something plays.
- `ear::Ear` gives what the microphone hears. A computer without one gives silence.

The mixer keeps the same time with and without a loudspeaker, so a test sees the same positions as a listener. Sound goes out
through CoreAudio on macOS, WASAPI on Windows and PulseAudio or PipeWire on Linux.

`cargo test -p bareapk-media --test ffmpeg` compares the decoders with `ffmpeg`, when that is installed.

Part of [BareAPK](https://bareapk.com), which runs Android apps as normal programs on macOS, Windows and Linux.
Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
