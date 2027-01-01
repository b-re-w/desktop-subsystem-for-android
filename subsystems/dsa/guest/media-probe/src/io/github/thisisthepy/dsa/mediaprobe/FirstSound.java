// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

package io.github.thisisthepy.dsa.mediaprobe;

import android.app.AlarmManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.AudioAttributes;
import android.media.AudioTimestamp;
import android.media.AudioTrack;
import android.media.MediaCodec;
import android.media.MediaExtractor;
import android.media.MediaFormat;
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
 *
 * "decoded" reads and decodes a file in this process, as most players do, up to the first sound it has
 * decoded, and says each step. "alarm" sets an alarm clock for after the rest, and plays as "notification"
 * does when it rings: what is late is counted from the time that it was set for. No app tells the system before that a
 * "notification" or a "decoded" comes, which is the worst case.
 */
final class FirstSound {
    /** After this the output has gone idle: the audio service lets it, 3 s after its last sound. */
    private static final long IDLE_MS = 6_000;
    private static final long LONGEST_MS = 10_000;
    /** How long an alarm clock is ahead: the device rests by then, and the host has put its memory away. */
    private static final long ALARM_MS = 60_000;
    private static final String RINGS = "io.github.thisisthepy.dsa.mediaprobe.RINGS";

    private FirstSound() {
    }

    static void run(Context context, String kind, Bundle results) throws Exception {
        for (String turn : new String[] {"first", "again"}) {
            String key = "sound." + kind + "." + turn;
            if (kind.equals("notification")) {
                notification(context, key, System.nanoTime(), results);
            } else if (kind.equals("decoded")) {
                decoded(context, key, results);
            } else if (kind.equals("alarm")) {
                alarm(context, key, results);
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
    private static void notification(Context context, String key, long began, Bundle results) throws Exception {
        File file = new File(context.getCacheDir(), "sound.wav");
        write(file);
        CountDownLatch ended = new CountDownLatch(1);
        long[] end = new long[1];
        String[] wrong = new String[1];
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

    /** From the time an alarm clock was set for, whose app then plays. */
    private static void alarm(Context context, String key, Bundle results) throws Exception {
        CountDownLatch rang = new CountDownLatch(1);
        BroadcastReceiver receiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context it, Intent intent) {
                rang.countDown();
            }
        };
        context.registerReceiver(receiver, new IntentFilter(RINGS), Context.RECEIVER_NOT_EXPORTED);
        try {
            PendingIntent rings = PendingIntent.getBroadcast(context, 0,
                    new Intent(RINGS).setPackage(context.getPackageName()),
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_CANCEL_CURRENT);
            long set = System.nanoTime() + ALARM_MS * 1_000_000;
            context.getSystemService(AlarmManager.class).setAlarmClock(
                    new AlarmManager.AlarmClockInfo(System.currentTimeMillis() + ALARM_MS, null), rings);
            if (!rang.await(ALARM_MS + LONGEST_MS, TimeUnit.MILLISECONDS)) {
                results.putString(key + ".error", "the alarm clock did not ring");
                return;
            }
            put(results, key + ".rang_us", set, System.nanoTime());
            notification(context, key, set, results);
        } finally {
            context.unregisterReceiver(receiver);
        }
    }

    /** From the wish to read a file to the first sound that is decoded, in this process. */
    private static void decoded(Context context, String key, Bundle results) throws Exception {
        File file = new File(context.getCacheDir(), "sound.wav");
        write(file);
        long began = System.nanoTime();
        MediaExtractor extractor = new MediaExtractor();
        MediaCodec codec = null;
        try {
            extractor.setDataSource(file.getPath());
            put(results, key + ".read_us", began, System.nanoTime());
            MediaFormat format = extractor.getTrackFormat(0);
            extractor.selectTrack(0);
            codec = MediaCodec.createDecoderByType(format.getString(MediaFormat.KEY_MIME));
            put(results, key + ".codec_us", began, System.nanoTime());
            codec.configure(format, null, null, 0);
            codec.start();
            MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            while (System.nanoTime() - began < LONGEST_MS * 1_000_000) {
                int in = codec.dequeueInputBuffer(0);
                if (in >= 0) {
                    int size = extractor.readSampleData(codec.getInputBuffer(in), 0);
                    codec.queueInputBuffer(in, 0, Math.max(size, 0), Math.max(extractor.getSampleTime(), 0),
                            size < 0 ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                    extractor.advance();
                }
                int out = codec.dequeueOutputBuffer(info, 2_000);
                if (out >= 0 && info.size > 0) {
                    put(results, key + ".late_us", began, System.nanoTime());
                    return;
                }
                if (out >= 0) {
                    codec.releaseOutputBuffer(out, false);
                }
            }
            results.putString(key + ".error", "nothing was decoded");
        } finally {
            if (codec != null) {
                codec.release();
            }
            extractor.release();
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
