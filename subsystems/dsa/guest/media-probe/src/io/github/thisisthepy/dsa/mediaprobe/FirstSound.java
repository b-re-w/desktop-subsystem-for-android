// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

package io.github.thisisthepy.dsa.mediaprobe;

import android.content.Context;
import android.media.AudioAttributes;
import android.media.AudioTimestamp;
import android.media.AudioTrack;
import android.media.MediaPlayer;
import android.os.Bundle;
import android.os.SystemClock;

import java.io.DataOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * How late a sound is that comes after a long silence, against one that comes soon after another.
 *
 * The same sound plays twice: first as the guest is found, with whatever the host put away of the
 * audio service while the guest rested, and again once the output went idle. What the first is later
 * than the second is what the rest cost. "notification" plays a file with a notification's attributes
 * through the media service, as the system plays one; "app" plays a track of the app's own. Only one of
 * them is measured after each rest, as the first brings back what the second needs.
 */
final class FirstSound {
    /** After this the output has gone idle: the audio service lets it, 3 s after its last sound. */
    private static final long IDLE_MS = 6_000;
    private static final long LONGEST_MS = 10_000;

    private FirstSound() {
    }

    static void run(Context context, String kind, Bundle results) throws Exception {
        for (String turn : new String[] {"first", "again"}) {
            String key = "sound." + kind + "." + turn;
            if (kind.equals("notification")) {
                notification(context, key, results);
            } else if (kind.equals("app")) {
                app(key, results);
            } else {
                throw new IllegalArgumentException("no kind of sound named " + kind);
            }
            if (turn.equals("first")) {
                SystemClock.sleep(IDLE_MS);
            }
        }
    }

    private static void put(Bundle results, String key, long fromNs, long toNs) {
        results.putString(key, String.valueOf((toNs - fromNs) / 1_000));
    }

    /** From the wish to play to the first frame at the speakers, by the output's own timestamp. */
    private static void app(String key, Bundle results) {
        short[] tone = MediaProbe.tone();
        long began = System.nanoTime();
        AudioTrack track = MediaProbe.track(AudioTrack.MODE_STREAM,
                MediaProbe.RATE / 10 * MediaProbe.CHANNELS * 2);
        try {
            track.play();
            put(results, key + ".started_us", began, System.nanoTime());
            AudioTimestamp at = new AudioTimestamp();
            long mixed = 0;
            long heard = 0;
            // 10 ms at a time, so that the output is looked at as often. The tone lasts a second.
            int piece = MediaProbe.RATE / 100 * MediaProbe.CHANNELS;
            for (int from = 0; from < tone.length; from += piece) {
                track.write(tone, from, piece);
                if (mixed == 0 && track.getPlaybackHeadPosition() > 0) {
                    mixed = System.nanoTime();
                }
                if (heard == 0 && track.getTimestamp(at) && at.framePosition > 0) {
                    heard = at.nanoTime - at.framePosition * 1_000_000_000L / MediaProbe.RATE;
                }
            }
            if (mixed != 0) {
                put(results, key + ".mixed_us", began, mixed);
            }
            if (heard != 0) {
                put(results, key + ".heard_us", began, heard);
            }
            results.putInt(key + ".underruns", track.getUnderrunCount());
        } finally {
            track.release();
        }
    }

    /**
     * From the wish to play to the end of the sound, without the sound's own length: what it began late
     * and what it stood still are both in it.
     */
    private static void notification(Context context, String key, Bundle results) throws Exception {
        File file = new File(context.getCacheDir(), "sound.wav");
        write(file);
        CountDownLatch ended = new CountDownLatch(1);
        long[] end = new long[1];
        String[] wrong = new String[1];
        long began = System.nanoTime();
        MediaPlayer player = new MediaPlayer();
        try {
            // This thread has no looper, so the player tells on the app's main one.
            player.setOnCompletionListener(it -> {
                end[0] = System.nanoTime();
                ended.countDown();
            });
            player.setOnErrorListener((it, what, extra) -> {
                wrong[0] = what + ", " + extra;
                ended.countDown();
                return true;
            });
            player.setAudioAttributes(new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_NOTIFICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                    .build());
            player.setDataSource(file.getPath());
            player.prepare();
            put(results, key + ".prepared_us", began, System.nanoTime());
            player.start();
            put(results, key + ".started_us", began, System.nanoTime());
            if (!ended.await(LONGEST_MS, TimeUnit.MILLISECONDS)) {
                wrong[0] = "it did not end";
            }
            if (wrong[0] != null) {
                results.putString(key + ".error", wrong[0]);
            } else {
                put(results, key + ".late_us", began + 1_000_000_000L, end[0]);
            }
        } finally {
            player.release();
            file.delete();
        }
    }

    /** The second of a tone as a WAV file. */
    private static void write(File file) throws IOException {
        short[] tone = MediaProbe.tone();
        int bytes = tone.length * 2;
        int frame = 2 * MediaProbe.CHANNELS;
        try (DataOutputStream out = new DataOutputStream(
                new java.io.BufferedOutputStream(new FileOutputStream(file)))) {
            out.writeBytes("RIFF");
            out.writeInt(Integer.reverseBytes(36 + bytes));
            out.writeBytes("WAVEfmt ");
            out.writeInt(Integer.reverseBytes(16));
            out.writeShort(Short.reverseBytes((short) 1));
            out.writeShort(Short.reverseBytes((short) MediaProbe.CHANNELS));
            out.writeInt(Integer.reverseBytes(MediaProbe.RATE));
            out.writeInt(Integer.reverseBytes(MediaProbe.RATE * frame));
            out.writeShort(Short.reverseBytes((short) frame));
            out.writeShort(Short.reverseBytes((short) 16));
            out.writeBytes("data");
            out.writeInt(Integer.reverseBytes(bytes));
            for (short sample : tone) {
                out.writeShort(Short.reverseBytes(sample));
            }
        }
    }
}
