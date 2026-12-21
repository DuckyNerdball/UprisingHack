package io.github.patricksmill.uprising;

import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioTrack;
import android.media.PlaybackParams;
import android.util.Log;
import java.io.DataInputStream;
import java.io.IOException;

/** One stream per preview surface. Always drain PCM, even with playback disabled. */
final class GameAudio implements AutoCloseable {
    private static final String TAG = "ZakuroPreview";
    private static final int CHANNELS = AudioFormat.CHANNEL_OUT_STEREO;
    private static final int PCM = AudioFormat.ENCODING_PCM_16BIT;
    private static final AudioAttributes GAME = new AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_GAME)
            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build();
    private final AudioManager manager;
    private final AudioFocusRequest focus;
    private final byte[] samples = new byte[8192];
    private AudioTrack track;
    private boolean active, requested, focused;
    private boolean signal;
    private long written, dropped;
    private long windowStart, windowFrames, baseline;
    private float speed = 1f;
    private boolean adaptive = true;
    private float volume = 1f;

    /** the Settings' Volume, 0 to 1 */
    synchronized void setVolume(float value) {
        volume = Math.max(0f, Math.min(1f, value));
        if (track != null) track.setVolume(volume);
    }

    GameAudio(AudioManager manager) {
        this.manager = manager;
        focus = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(GAME).setOnAudioFocusChangeListener(this::focusChanged)
                .setWillPauseWhenDucked(true).build();
    }

    synchronized void open(int rate) {
        if (!active) return;
        try {
            int min = AudioTrack.getMinBufferSize(rate, CHANNELS, PCM);
            if (min <= 0) throw new IllegalArgumentException("Unsupported rate " + rate);
            track = new AudioTrack.Builder().setAudioAttributes(GAME)
                    .setAudioFormat(new AudioFormat.Builder().setEncoding(PCM)
                            .setChannelMask(CHANNELS).setSampleRate(rate).build())
                    .setBufferSizeInBytes(Math.max(min, (rate / 5) * 4))
                    .setTransferMode(AudioTrack.MODE_STREAM).build();
            track.setVolume(volume);
            Log.i(TAG, "Stereo PCM " + rate + " Hz");
            request();
        } catch (RuntimeException error) {
            Log.w(TAG, "Audio unavailable", error);
            close();
        }
    }

    private void request() {
        if (track == null || requested) return;
        requested = manager.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        if (requested) focusChanged(AudioManager.AUDIOFOCUS_GAIN);
    }

    private synchronized void focusChanged(int change) {
        if (track == null || !active) return;
        focused = requested && change == AudioManager.AUDIOFOCUS_GAIN;
        if (change == AudioManager.AUDIOFOCUS_LOSS) requested = false;
        if (focused) {
            baseline = written;
            windowStart = windowFrames = 0;
            track.play();
        }
        else {
            track.pause();
            track.flush();
        }
    }

    synchronized void setActive(boolean enabled) {
        active = enabled;
        if (enabled) request();
        else {
            if (requested) manager.abandonAudioFocusRequest(focus);
            requested = focused = false;
            if (track != null) {
                track.pause();
                track.flush();
            }
        }
    }

    void read(DataInputStream input) throws IOException {
        int frames = input.readInt();
        if (frames < 0 || frames > 65536) throw new IOException("Invalid audio block");
        for (int left = frames * 4; left > 0;) {
            int bytes = Math.min(left, samples.length);
            input.readFully(samples, 0, bytes);
            play(bytes);
            left -= bytes;
        }
    }

    // Estimate the DSP's real-time supply over several video frames. Keep
    // normal speed at full frame rate and let Android preserve pitch when slow.
    private void adjustSpeed(int frames) {
        if (!adaptive) return;
        long now = System.nanoTime();
        long elapsed = now - windowStart;
        if (windowStart == 0 || elapsed > 1_000_000_000L) {
            windowStart = now;
            windowFrames = 0;
            return;
        }
        windowFrames += frames;
        if (elapsed < 250_000_000L) return;
        int rate = track.getSampleRate();
        float supply = windowFrames * 1_000_000_000f / elapsed / rate;
        windowStart = now;
        windowFrames = 0;
        long played = Integer.toUnsignedLong(track.getPlaybackHeadPosition());
        float queued = Math.max(0, written - baseline - played) / (float) rate;
        float target = supply >= 0.97f ? 1f : supply;
        if (queued < 0.06f) target -= 0.1f;
        if (queued > 0.13f) target += 0.12f;
        target = Math.max(0.5f, Math.min(1f, target));
        if (Math.abs(target - speed) < 0.04f && target != 1f || speed == target) return;
        try {
            track.setPlaybackParams(new PlaybackParams().setPitch(1f).setSpeed(target));
            speed = target;
        } catch (IllegalArgumentException | IllegalStateException unsupported) {
            adaptive = false;
            Log.w(TAG, "Adaptive audio unavailable", unsupported);
        }
    }

    private synchronized void play(int bytes) {
        if (!focused || track == null) return;
        adjustSpeed(bytes / 4);
        // Never block the frame reader when a slow output device fills its queue.
        int count = track.write(samples, 0, bytes, AudioTrack.WRITE_NON_BLOCKING);
        if (count < 0) {
            Log.w(TAG, "Audio write failed " + count);
            close();
            return;
        }
        written += count / 4;
        dropped += (bytes - count) / 4;
        if (!signal) {
            for (int i = 0; i < count; i++) {
                if (samples[i] != 0) {
                    signal = true;
                    Log.i(TAG, "First non-silent PCM written at sample " + written);
                    break;
                }
            }
        }
    }

    @Override public synchronized void close() {
        if (track != null) {
            Log.i(TAG, "Audio frames written=" + written + " played=" + track.getPlaybackHeadPosition()
                    + " dropped=" + dropped + " underruns=" + track.getUnderrunCount());
            setActive(false);
            track.release();
            track = null;
        }
        active = false;
    }
}
