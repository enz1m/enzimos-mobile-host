#!/usr/bin/env python3
"""enzimOS's own ringtones, notification sounds and alarms: short scores rendered by FluidSynth
through MuseScore General (an MIT-licensed General MIDI soundfont, from FluidR3), loudness-matched
per kind and encoded as Ogg Vorbis into the Magisk module's media folders, where Android lists
them beside its own. The other sound sets come from tools/import_sounds.py; credits in
magisk_module/system/product/media/audio/CREDITS.md. Needs fluidsynth and ffmpeg (libvorbis).
Run from the repo root:

    python3 tools/make_sounds.py
"""
import hashlib
import json
import os
import struct
import subprocess
import tempfile
import urllib.request

SF_URL = "https://ftp.osuosl.org/pub/musescore/soundfont/MuseScore_General/MuseScore_General.sf3"
SF_SHA256 = "5b85b6c2c61d10b2b91cddd41efcce7b25cd31c8271d511c73afafbef20b6fa3"
SF = "build/sounds/MuseScore_General.sf3"
OUT = "magisk_module/system/product/media/audio"
RATE = 48000
TPQ = 480

# General MIDI programs (0-based)
PIANO, RHODES, CELESTA, GLOCK, MUSICBOX, VIBES, MARIMBA, XYLO, TUBULAR = 0, 4, 8, 9, 10, 11, 12, 13, 14
NYLON, ACBASS, FINGERBASS, HARP, STRINGS, PAD_WARM, PAD_NEWAGE, KALIMBA, STEEL = 24, 32, 33, 46, 48, 89, 88, 108, 114
NAMES = {"C": 0, "D": 2, "E": 4, "F": 5, "G": 7, "A": 9, "B": 11}


def n(s):
    """'C#5' → MIDI note"""
    k = NAMES[s[0]]
    r = s[1:]
    if r[0] == "#":
        k, r = k + 1, r[1:]
    elif r[0] == "b":
        k, r = k - 1, r[1:]
    return 12 * (int(r) + 1) + k


def vlq(v):
    b = [v & 0x7F]
    v >>= 7
    while v:
        b.insert(0, 0x80 | (v & 0x7F))
        v >>= 7
    return bytes(b)


def midi(path, bpm, parts):
    """parts: [(channel, program, [(beat, note, velocity, beats)…], volume)]"""
    ev = []
    for ch, prog, notes, vol in parts:
        ev.append((0, 0, bytes([0xC0 | ch, prog])))
        ev.append((0, 0, bytes([0xB0 | ch, 7, vol])))
        ev.append((0, 0, bytes([0xB0 | ch, 91, 50])))  # reverb send
        for beat, note, vel, dur in notes:
            on = int(beat * TPQ)
            off = int((beat + dur) * TPQ)
            ev.append((on, 2, bytes([0x90 | ch, n(note) if isinstance(note, str) else note, vel])))
            ev.append((off, 1, bytes([0x80 | ch, n(note) if isinstance(note, str) else note, 0])))
    ev.sort(key=lambda e: (e[0], e[1]))
    trk = bytearray(b"\x00\xff\x51\x03" + struct.pack(">I", int(60_000_000 / bpm))[1:])
    last = 0
    for t, _, data in ev:
        trk += vlq(t - last) + data
        last = t
    trk += b"\x00\xff\x2f\x00"
    with open(path, "wb") as f:
        f.write(b"MThd" + struct.pack(">IHHH", 6, 0, 1, TPQ))
        f.write(b"MTrk" + struct.pack(">I", len(trk)) + trk)


def render(name, kind, title, bpm, parts, length=None, lufs=-16.0, loop=False):
    """length: seconds to keep (a loop's exact length); otherwise the silent tail is trimmed"""
    d = os.path.join(OUT, kind)
    os.makedirs(d, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        mid, wav, cut = (os.path.join(tmp, x) for x in ("a.mid", "a.wav", "b.wav"))
        midi(mid, bpm, parts)
        subprocess.run(["fluidsynth", "-ni", "-q", "-g", "0.5", "-r", str(RATE), "-R", "1", "-C", "0",
                        "-o", "synth.reverb.room-size=0.45", "-o", "synth.reverb.damp=0.35",
                        "-o", "synth.reverb.width=0.9", "-o", "synth.reverb.level=0.6",
                        "-F", wav, SF, mid], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if length:
            # a loop: exactly its length, with short fades so the seam doesn't click
            filt = f"atrim=0:{length},afade=t=in:d=0.005,afade=t=out:st={length - 0.08}:d=0.08"
        else:
            filt = "silenceremove=stop_periods=-1:stop_duration=0.3:stop_threshold=-62dB,areverse,afade=t=in:d=0.06,areverse"
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", wav, "-af", filt, cut], check=True)
        # loudness-matched within each kind, peaks under -1 dBTP
        m = subprocess.run(["ffmpeg", "-i", cut, "-af", f"loudnorm=I={lufs}:TP=-1.5:LRA=11:print_format=json", "-f", "null", "-"],
                           capture_output=True, text=True).stderr
        j = json.loads(m[m.rindex("{"):m.rindex("}") + 1])
        norm = (f"loudnorm=I={lufs}:TP=-1.5:LRA=11:measured_I={j['input_i']}:measured_TP={j['input_tp']}:"
                f"measured_LRA={j['input_lra']}:measured_thresh={j['input_thresh']}:offset={j['target_offset']}:linear=true")
        out = os.path.join(d, f"{name}.ogg")
        meta = ["-metadata", f"title={title}", "-metadata", "artist=enzimOS"]
        if loop:
            meta += ["-metadata", "ANDROID_LOOP=true"]
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", cut, "-af", norm + f",aresample={RATE}",
                        "-c:a", "libvorbis", "-q:a", "5", *meta, out], check=True)
    dur = float(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", out],
                               capture_output=True, text=True).stdout)
    print(f"{kind}/{name}.ogg  {dur:.2f}s  {title}")


def soundfont():
    if os.path.exists(SF) and hashlib.sha256(open(SF, "rb").read()).hexdigest() == SF_SHA256:
        return
    os.makedirs(os.path.dirname(SF), exist_ok=True)
    print(f"downloading {SF_URL}")
    data = urllib.request.urlopen(SF_URL).read()
    if hashlib.sha256(data).hexdigest() != SF_SHA256:
        raise SystemExit("the soundfont's checksum doesn't match")
    with open(SF, "wb") as f:
        f.write(data)


def seq(notes, start=0.0, step=0.5, vel=90, dur=None):
    """consecutive notes from start, each step beats apart ('-' rests)"""
    out = []
    for i, x in enumerate(notes):
        if x != "-":
            out.append((start + i * step, x, vel, dur or step * 1.6))
    return out


def chord(beat, notes, vel=70, dur=2.0, roll=0.0):
    return [(beat + i * roll, x, vel, dur) for i, x in enumerate(notes)]


# ── notifications: short (under ~1.2 s), two to four notes, rising = good news, mid register ──
def notifications():
    K, L = "notifications", -18.0
    render("EnzLumen", K, "Lumen", 120, [
        (0, VIBES, seq(["G5", "D6"], step=0.22, vel=95, dur=1.2), 110),
        (1, CELESTA, seq(["G6", "D7"], start=0.02, step=0.22, vel=55, dur=0.8), 80)], lufs=L)
    render("EnzPetal", K, "Petal", 120, [
        (0, KALIMBA, seq(["E5", "B5"], step=0.25, vel=100, dur=1.0), 115)], lufs=L)
    render("EnzChime", K, "Chime", 120, [
        (0, CELESTA, seq(["C6", "E6", "G6", "C7"], step=0.12, vel=85, dur=0.9), 110),
        (1, VIBES, [(0.36, "C6", 95, 1.2)], 110)], lufs=L)
    render("EnzKnock", K, "Knock", 120, [
        (0, MARIMBA, seq(["A5", "A5"], step=0.24, vel=105, dur=0.6), 120),
        (1, MARIMBA, seq(["A4", "A4"], step=0.24, vel=60, dur=0.6), 90)], lufs=L)
    render("EnzDew", K, "Dew", 120, [
        (0, GLOCK, seq(["D6", "A6"], step=0.2, vel=80, dur=0.9), 95),
        (1, HARP, seq(["D5", "A5"], step=0.2, vel=85, dur=1.2), 100)], lufs=L)
    render("EnzBloom", K, "Bloom", 120, [
        (0, RHODES, chord(0, ["F4", "A4", "C5", "E5", "G5"], vel=80, dur=1.6, roll=0.06), 115)], lufs=L)
    render("EnzHop", K, "Hop", 120, [
        (0, STEEL, seq(["C6", "G6"], step=0.2, vel=100, dur=0.8), 110)], lufs=L)
    render("EnzSpark", K, "Spark", 120, [
        (0, XYLO, seq(["D6", "E6", "G6", "A6"], step=0.1, vel=80, dur=0.4), 100),
        (1, VIBES, [(0.32, "A5", 95, 1.0)], 110)], lufs=L)
    render("EnzPing", K, "Ping", 120, [
        (0, TUBULAR, [(0, "E5", 80, 1.5)], 95),
        (1, CELESTA, [(0, "E6", 50, 0.8)], 70)], lufs=L)


# ── ringtones: a clear hook over a bass line (heard in noise and with high-frequency hearing loss),
#    major keys, 110–124 bpm; Android loops them ──
def ringtones():
    K, L = "ringtones", -14.0

    # Morning Walk: a marimba hook in D over a walking bass
    bpm = 116
    hook = ["D5", "F#5", "A5", "F#5", "B5", "A5", "F#5", "E5", "D5", "E5", "F#5", "A5", "G5", "F#5", "E5", "-"]
    hook2 = ["D5", "F#5", "A5", "F#5", "B5", "A5", "F#5", "A5", "D6", "C#6", "B5", "A5", "B5", "C#6", "D6", "-"]
    mel = seq(hook, step=0.5, vel=100, dur=0.6) + seq(hook2, start=8, step=0.5, vel=100, dur=0.6)
    bass = []
    for bar, root in enumerate(["D3", "B2", "G2", "A2", "D3", "B2", "G2", "A2"]):
        bass += [(bar * 2, root, 90, 0.9), (bar * 2 + 1, root, 70, 0.9)]
    render("EnzMorningWalk", K, "Morning Walk", bpm, [
        (0, MARIMBA, mel, 120), (1, ACBASS, bass, 80),
        (2, KALIMBA, seq(["-", "A5", "-", "A5"] * 8, step=0.5, vel=70, dur=0.3), 85)],
        length=16 * 60 / bpm, lufs=L, loop=True)

    # Harbor: vibraphone and harp over I–vi–IV–V in G
    bpm = 108
    prog = [["G4", "B4", "D5"], ["E4", "G4", "B4"], ["C4", "E4", "G4"], ["D4", "F#4", "A4"]]
    harp, vib, bass = [], [], []
    for i, ch in enumerate(prog * 2):
        b = i * 2
        harp += [(b + j * 0.25, x, 75, 1.0) for j, x in enumerate(ch + [ch[0][:-1] + str(int(ch[0][-1]) + 1)] + ch[::-1][1:] + [ch[0]])][:8]
        bass.append((b, ch[0][:-1] + "2", 85, 1.8))
    top = ["D6", "B5", "-", "G5", "E6", "D6", "B5", "-", "C6", "B5", "A5", "G5", "A5", "-", "F#5", "-"]
    vib = seq(top * 2, step=0.5, vel=95, dur=0.9)
    render("EnzHarbor", K, "Harbor", bpm, [
        (0, VIBES, vib, 127), (1, HARP, harp, 78), (2, FINGERBASS, bass, 62)],
        length=16 * 60 / bpm, lufs=L, loop=True)

    # Lantern: a music-box waltz with celesta answers
    bpm = 132
    w = ["E5", "G5", "C6", "B5", "G5", "E5", "F5", "A5", "D6", "C6", "A5", "F5",
         "G5", "B5", "D6", "C6", "B5", "G5", "C6", "-", "G5", "C6", "-", "-"]
    bass = []
    for bar, r in enumerate(["C3", "F3", "G3", "C3"] * 2):
        bass += [(bar * 3, r, 80, 1.0), (bar * 3 + 1, r[:-1] + "4", 45, 0.5), (bar * 3 + 2, r[:-1] + "4", 45, 0.5)]
    render("EnzLantern", K, "Lantern", bpm, [
        (0, MUSICBOX, seq(w * 2, step=0.5, vel=100, dur=1.0), 120),
        (1, CELESTA, seq(w[::2] * 2, start=0.25, step=1.0, vel=60, dur=0.6), 85),
        (2, HARP, bass, 90)], length=24 * 60 / bpm, lufs=L, loop=True)

    # Island: steel drums, syncopated, in F
    bpm = 120
    r = ["F5", "-", "A5", "C6", "-", "A5", "C6", "-", "D6", "C6", "-", "A5", "G5", "-", "F5", "-"]
    r2 = ["F5", "-", "A5", "C6", "-", "A5", "C6", "-", "F6", "E6", "-", "C6", "D6", "-", "C6", "-"]
    bass = []
    for bar, root in enumerate(["F2", "Bb2", "C3", "F2"] * 2):
        bass += [(bar * 2, root, 95, 0.7), (bar * 2 + 0.75, root, 70, 0.4), (bar * 2 + 1.5, root[:-1] + "3", 80, 0.4)]
    render("EnzIsland", K, "Island", bpm, [
        (0, STEEL, seq(r + r2, step=0.25 * 2, vel=105, dur=0.4), 120),
        (1, FINGERBASS, bass, 70),
        (2, MARIMBA, seq(["-", "C5", "-", "C5"] * 8, step=0.5, vel=65, dur=0.2), 90)],
        length=16 * 60 / bpm, lufs=L, loop=True)

    # Brightside: piano and marimba, a pop riff in A
    bpm = 122
    riff = ["A4", "C#5", "E5", "A5", "-", "E5", "B5", "A5", "-", "F#5", "E5", "C#5", "E5", "-", "B4", "-"]
    piano = []
    for bar, ch in enumerate([["A3", "C#4", "E4"], ["F#3", "A3", "C#4"], ["D3", "F#3", "A3"], ["E3", "G#3", "B3"]] * 2):
        piano += chord(bar * 2, ch, vel=65, dur=0.45) + chord(bar * 2 + 1.0, ch, vel=55, dur=0.45) + chord(bar * 2 + 1.5, ch, vel=60, dur=0.4)
    render("EnzBrightside", K, "Brightside", bpm, [
        (0, MARIMBA, seq(riff * 2, step=0.5, vel=105, dur=0.5), 120),
        (1, PIANO, piano, 85),
        (2, ACBASS, [(b * 2, c, 85, 1.8) for b, c in enumerate(["A2", "F#2", "D2", "E2"] * 2)], 78)],
        length=16 * 60 / bpm, lufs=L, loop=True)

    # Pebbles: kalimba, pentatonic, gentle but bright
    bpm = 112
    k = ["C5", "E5", "G5", "A5", "G5", "E5", "D5", "G5", "C5", "E5", "G5", "C6", "A5", "G5", "E5", "-"]
    k2 = ["D5", "F5", "A5", "C6", "A5", "F5", "E5", "G5", "C5", "E5", "G5", "C6", "D6", "C6", "G5", "-"]
    render("EnzPebbles", K, "Pebbles", bpm, [
        (0, KALIMBA, seq(k + k2, step=0.5, vel=105, dur=0.8), 120),
        (1, NYLON, [(b * 4, x, 75, 3.8) for b, x in enumerate(["C3", "A2", "F2", "G2"])], 95)],
        length=16 * 60 / bpm, lufs=L, loop=True)

    # Classic: a bell telephone's double ring, played on glockenspiel and tubular bells
    bpm = 120
    ring = []
    for burst in (0.0, 0.8):
        for i in range(8):
            ring.append((burst + i * 0.1, "E6" if i % 2 == 0 else "C#6", 95, 0.12))
    for b in (4.0, 4.8):
        for i in range(8):
            ring.append((b + i * 0.1, "E6" if i % 2 == 0 else "C#6", 95, 0.12))
    render("EnzClassic", K, "Classic", bpm, [
        (0, GLOCK, ring, 120),
        (1, TUBULAR, [(0, "E5", 70, 1.5), (4.0, "E5", 70, 1.5)], 85),
        (2, VIBES, [(t, "A5", 80, 0.2) for t, x, _, _ in ring if x == "E6"], 95)],
        length=8 * 60 / bpm, lufs=L, loop=True)

    # Drift: Rhodes chords and a soft pad, calm
    bpm = 96
    prog = [["D4", "F#4", "A4", "C#5"], ["B3", "D4", "F#4", "A4"], ["G3", "B3", "D4", "F#4"], ["A3", "C#4", "E4", "G4"]]
    rh = []
    for i, ch in enumerate(prog):
        rh += chord(i * 4, ch, vel=85, dur=1.4, roll=0.05) + chord(i * 4 + 1.5, ch[1:], vel=65, dur=1.0) + chord(i * 4 + 2.5, ch, vel=70, dur=1.4, roll=0.03)
    mel = seq(["F#5", "-", "A5", "E5", "-", "-", "D5", "-", "F#5", "-", "E5", "D5", "C#5", "-", "-", "-",
               "D5", "-", "F#5", "B5", "-", "-", "A5", "-", "G5", "F#5", "E5", "-", "E5", "-", "-", "-"], step=0.5, vel=90, dur=0.9)
    render("EnzDrift", K, "Drift", bpm, [
        (0, RHODES, rh, 78), (1, PAD_WARM, [(i * 4, c[0][:-1] + "3", 85, 3.9) for i, c in enumerate(prog)], 100),
        (2, VIBES, mel, 100)], length=16 * 60 / bpm, lufs=L, loop=True)


# ── alarms: melodic (reported less grogginess than tonal beeps), starting soft and building ──
def alarms():
    K, L = "alarms", -14.0

    # First Light: harp arpeggios, then marimba, then glockenspiel on top
    bpm = 100
    arp = ["C4", "G4", "C5", "E5", "G5", "E5", "C5", "G4"]
    progs = [0, -3, 5, 7]  # C, A minor, F, G (semitones from C)
    harp, mar, glock = [], [], []
    for rep in range(4):
        for i, shift in enumerate(progs):
            b = rep * 16 + i * 4
            notes = [n(x) + shift + (-12 if shift > 4 else 0) for x in arp]
            harp += [(b + j * 0.5, x, 55 + rep * 12, 0.9) for j, x in enumerate(notes)]
            if rep >= 1:
                mar += [(b + j, x + 12, 60 + rep * 12, 0.6) for j, x in enumerate(notes[2:6])]
            if rep >= 2:
                glock += [(b + 0.5 + j * 1.0, x + 24, 55 + rep * 10, 0.4) for j, x in enumerate(notes[::2])]
    render("EnzFirstLight", K, "First Light", bpm, [
        (0, HARP, harp, 110), (1, MARIMBA, mar, 110), (2, GLOCK, glock, 90)],
        length=64 * 60 / bpm, lufs=L, loop=True)

    # Rise: a piano melody over strings, getting fuller
    bpm = 92
    mel = ["E5", "G5", "A5", "G5", "E5", "D5", "C5", "D5", "E5", "G5", "C6", "B5", "A5", "G5", "-", "-"]
    piano, strings = [], []
    for rep in range(3):
        piano += seq(mel, start=rep * 8, step=0.5, vel=70 + rep * 15, dur=0.8)
        for i, ch in enumerate([["C3", "G3", "E4"], ["A2", "E3", "C4"], ["F2", "C3", "A3"], ["G2", "D3", "B3"]]):
            piano += chord(rep * 8 + i * 2, ch, vel=55 + rep * 10, dur=1.9, roll=0.04)
            if rep >= 1:
                strings += chord(rep * 8 + i * 2, [x[:-1] + str(int(x[-1]) + 1) for x in ch], vel=50 + rep * 15, dur=2.0)
    render("EnzRise", K, "Rise", bpm, [
        (0, PIANO, piano, 115), (1, STRINGS, strings, 80)], length=24 * 60 / bpm, lufs=L, loop=True)

    # Daylight: kalimba and vibraphone, getting busier
    bpm = 110
    k = ["G5", "B5", "D6", "B5", "A5", "C6", "E6", "C6", "G5", "B5", "D6", "G6", "F#6", "D6", "A5", "-"]
    kal, vib = [], []
    for rep in range(4):
        kal += seq(k, start=rep * 8, step=0.5, vel=60 + rep * 14, dur=0.6)
        if rep >= 2:
            vib += seq(["G4", "-", "E4", "-", "C4", "-", "D4", "-"], start=rep * 8, step=1.0, vel=60 + rep * 10, dur=1.8)
    render("EnzDaylight", K, "Daylight", bpm, [
        (0, KALIMBA, kal, 120), (1, VIBES, vib, 100)], length=32 * 60 / bpm, lufs=L, loop=True)


def ui():
    # low battery: a soft falling pair, not alarming
    render("EnzLowBattery", "ui", "Low battery", 120, [
        (0, VIBES, seq(["E5", "C5"], step=0.3, vel=90, dur=1.0), 110)], lufs=-20.0)


if __name__ == "__main__":
    soundfont()
    notifications()
    ringtones()
    alarms()
    ui()
