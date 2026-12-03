#!/usr/bin/env python3
"""Synthesise enzUI's sound set (notification, ringtone, alarm and low-battery sounds) into the
Magisk module's media folders, where Android lists them beside its own and the module's
system.prop makes them the defaults. Every sound is generated here (no samples), so the set is
ours to ship. Needs numpy and ffmpeg (libvorbis). Run from the repo root:

    python3 tools/make_sounds.py
"""
import os
import subprocess
import tempfile
import wave

import numpy as np

RATE = 48000
OUT = "magisk_module/system/product/media/audio"


def note(name):
    """'A4' / 'C#5' → frequency"""
    names = {"C": -9, "D": -7, "E": -5, "F": -4, "G": -2, "A": 0, "B": 2}
    semis = names[name[0]]
    rest = name[1:]
    if rest.startswith("#"):
        semis += 1
        rest = rest[1:]
    elif rest.startswith("b"):
        semis -= 1
        rest = rest[1:]
    octave = int(rest)
    return 440.0 * 2 ** ((semis + (octave - 4) * 12) / 12)


def mallet(freq, dur, bright=1.0, kind="marimba"):
    """A struck tone: a few inharmonic partials with their own decays and a soft mallet attack"""
    t = np.arange(int(dur * RATE)) / RATE
    if kind == "marimba":
        partials = [(1.0, 1.0, 2.2), (3.93, 0.32 * bright, 7.0), (9.2, 0.08 * bright, 14.0)]
    elif kind == "bell":
        partials = [(1.0, 1.0, 1.5), (2.0, 0.45 * bright, 2.6), (3.01, 0.22 * bright, 3.8), (4.2, 0.12 * bright, 5.5), (5.43, 0.05 * bright, 8.0)]
    else:  # glass: a pure, airy tone
        partials = [(1.0, 1.0, 2.8), (2.0, 0.18 * bright, 4.5), (4.0, 0.05 * bright, 9.0)]
    out = np.zeros_like(t)
    for ratio, amp, decay in partials:
        f = freq * ratio
        if f > RATE / 2.2:
            continue
        out += amp * np.sin(2 * np.pi * f * t) * np.exp(-decay * t * (freq / 600.0) ** 0.35)
    attack = np.clip(t / 0.004, 0, 1)
    # the mallet's thump: a short, low-passed noise burst under the attack
    rng = np.random.default_rng(int(freq))
    thump = rng.standard_normal(len(t)) * np.exp(-t / 0.006) * 0.05 * bright
    thump = np.convolve(thump, np.ones(12) / 12, mode="same")
    return (out * attack + thump) / sum(p[1] for p in partials)


def reverb(x, seconds=1.2, mix=0.22):
    """A small room: convolution with decaying, smoothed noise"""
    n = int(seconds * RATE)
    rng = np.random.default_rng(7)
    ir = rng.standard_normal(n) * np.exp(-np.arange(n) / (RATE * seconds / 6.5))
    ir = np.convolve(ir, np.ones(24) / 24, mode="same")
    ir /= np.sqrt(np.sum(ir**2))
    dry = np.concatenate([x, np.zeros(n)])
    wet = np.convolve(x, ir)[: len(dry)]
    wet = np.concatenate([wet, np.zeros(len(dry) - len(wet))])
    return dry * (1 - mix) + wet * mix


def sequence(events, total, kind="marimba", bright=1.0, tail=1.6):
    """events: (start s, note, velocity[, duration])"""
    out = np.zeros(int((total + tail) * RATE))
    for ev in events:
        start, name, vel = ev[:3]
        dur = ev[3] if len(ev) > 3 else tail
        tone = mallet(note(name), dur, bright, kind) * vel
        i = int(start * RATE)
        out[i : i + len(tone)] += tone[: len(out) - i]
    return out


def stereo(x, width=0.12):
    """A little width: the right channel a few ms behind"""
    d = int(0.0045 * RATE)
    right = np.concatenate([np.zeros(d), x[:-d]])
    return np.stack([x * (1 - width) + right * width, right * (1 - width) + x * width], axis=1)


def finish(x, peak_db=-1.5, fade=0.04, trim=True):
    if trim:
        # drop the silent tail
        env = np.abs(x)
        idx = np.where(env > 10 ** (-60 / 20) * env.max())[0]
        x = x[: idx[-1] + 1] if len(idx) else x
    f = int(fade * RATE)
    x[-f:] *= np.linspace(1, 0, f)
    return x / np.abs(x).max() * 10 ** (peak_db / 20)


def write(path, x, title, loop=False):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    data = (np.clip(stereo(x), -1, 1) * 32767).astype(np.int16)
    with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tmp:
        wav = tmp.name
    with wave.open(wav, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(data.tobytes())
    meta = ["-metadata", f"title={title}", "-metadata", "artist=enzUI"]
    if loop:
        meta += ["-metadata", "ANDROID_LOOP=true"]
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", wav, "-c:a", "libvorbis", "-q:a", "5", *meta, path], check=True)
    os.unlink(wav)
    print(f"{path}: {len(x) / RATE:.2f} s")


def notifications():
    d = f"{OUT}/notifications"
    # Ripple (the default): two rising notes, light and short
    write(f"{d}/EnzRipple.ogg", finish(reverb(sequence([(0.0, "E6", 0.8), (0.11, "B6", 0.62)], 0.2, "glass", tail=0.9), 0.9)), "Ripple")
    # Pebble: one round marimba note with an octave glint
    write(f"{d}/EnzPebble.ogg", finish(reverb(sequence([(0.0, "G5", 0.9), (0.012, "G6", 0.22)], 0.05, "marimba", tail=0.8), 0.8)), "Pebble")
    # Glint: a quick major arpeggio
    write(f"{d}/EnzGlint.ogg", finish(reverb(sequence([(0.0, "C6", 0.7), (0.075, "E6", 0.62), (0.15, "G6", 0.6)], 0.2, "glass", tail=0.9), 0.9)), "Glint")
    # Drop: a soft falling pair, for quieter apps
    write(f"{d}/EnzDrop.ogg", finish(reverb(sequence([(0.0, "A5", 0.75), (0.13, "E5", 0.6)], 0.2, "bell", 0.7, tail=1.0), 1.0)), "Drop")


def ringtones():
    d = f"{OUT}/ringtones"
    # Daybreak (the default): a marimba figure over two bars, played twice (Android loops it)
    figure = ["E5", "G#5", "B5", "E6", "B5", "G#5", "C#6", "B5"]
    figure2 = ["A5", "C#6", "E6", "A6", "E6", "C#6", "B5", "G#5"]
    ev = []
    step = 0.15
    for rep in range(2):
        base = rep * 2.8
        for i, n in enumerate(figure):
            ev.append((base + i * step, n, 0.85 if i % 4 == 0 else 0.62))
        for i, n in enumerate(figure2):
            ev.append((base + 1.4 + i * step, n, 0.85 if i % 4 == 0 else 0.62))
        ev.append((base, "E4", 0.55, 1.4))
        ev.append((base + 1.4, "A4", 0.55, 1.4))
    x = reverb(sequence(ev, 5.6, "marimba", tail=1.4), 1.2, 0.18)
    write(f"{d}/EnzDaybreak.ogg", finish(x[: int(6.4 * RATE)], -1.0, 0.3, trim=False), "Daybreak", loop=True)
    # Tidal: slow bell chords, calm
    chords = [("C5", "E5", "G5"), ("A4", "C5", "E5"), ("F4", "A4", "C5"), ("G4", "B4", "D5")]
    ev = []
    for i, ch in enumerate(chords):
        for j, n in enumerate(ch):
            ev.append((i * 1.0 + j * 0.06, n, 0.6))
        ev.append((i * 1.0 + 0.5, ch[-1].replace("5", "6").replace("4", "5"), 0.35))
    x = reverb(sequence(ev, 4.0, "bell", 0.8, tail=1.6), 1.6, 0.25)
    write(f"{d}/EnzTidal.ogg", finish(x[: int(4.8 * RATE)], -1.0, 0.4, trim=False), "Tidal", loop=True)


def alarms():
    d = f"{OUT}/alarms"
    # Sunrise (the default): rising arpeggios that get busier
    ev = []
    t = 0.0
    scale = ["C5", "E5", "G5", "C6", "E6", "G6", "C7"]
    for bar in range(6):
        n = 3 + bar
        for i in range(n):
            ev.append((t + i * (1.6 / n), scale[i % len(scale)], 0.55 + 0.07 * bar))
        t += 1.6
    x = reverb(sequence(ev, t, "glass", tail=1.2), 1.0, 0.18)
    write(f"{d}/EnzSunrise.ogg", finish(x[: int(t * RATE)], -1.0, 0.2, trim=False), "Sunrise", loop=True)
    # Beacon: a clear repeated pair, hard to sleep through
    ev = []
    for i in range(8):
        ev.append((i * 0.8, "A5", 0.9))
        ev.append((i * 0.8 + 0.16, "E6", 0.8))
    x = reverb(sequence(ev, 6.4, "marimba", 1.2, tail=0.8), 0.8, 0.15)
    write(f"{d}/EnzBeacon.ogg", finish(x[: int(6.4 * RATE)], -1.0, 0.2, trim=False), "Beacon", loop=True)


def ui():
    d = f"{OUT}/ui"
    write(f"{d}/EnzLowBattery.ogg", finish(reverb(sequence([(0.0, "E5", 0.7), (0.16, "C5", 0.6)], 0.2, "bell", 0.6, tail=0.9), 0.9)), "Low battery")


if __name__ == "__main__":
    notifications()
    ringtones()
    alarms()
    ui()
