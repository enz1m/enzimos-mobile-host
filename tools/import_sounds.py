#!/usr/bin/env python3
"""The open-licensed sound sets beside enzimOS's own (tools/make_sounds.py): Ubuntu Touch's
ringtones and notifications, Plasma Mobile's and a few of KDE's Ocean theme. Downloaded from
pinned upstream releases, given titles, loudness-matched to enzimOS's own sounds per kind and
written to the Magisk module's media folders, with CREDITS.md (author and license of each file).
Needs git, ffmpeg (libvorbis) and network. Run from the repo root:

    python3 tools/import_sounds.py
"""
import hashlib
import json
import os
import subprocess
import tarfile
import tempfile
import urllib.request

OUT = "magisk_module/system/product/media/audio"
WORK = "build/sounds"
UBUNTU = ("http://archive.ubuntu.com/ubuntu/pool/universe/u/ubuntu-touch-sounds/ubuntu-touch-sounds_15.08build2.tar.gz",
          "e1f7ab4d3ba42aecb5a5cc2f4a254c2ae99d013106ec26b6e95b002b928e3851")
PLASMA = ("https://invent.kde.org/plasma-mobile/plasma-mobile-sounds.git", "320838cdd9fdd0498ac0aeab6e37f2616db641a0")
OCEAN = ("https://invent.kde.org/plasma/ocean-sound-theme.git", "8ac702149e2e0695f6f588e2ba75e6ab111eb255")
LUFS = {"ringtones": -14.0, "notifications": -18.0, "alarms": -14.0}
LICENSE_URL = {
    "CC0-1.0": "https://creativecommons.org/publicdomain/zero/1.0/",
    "CC-BY-4.0": "https://creativecommons.org/licenses/by/4.0/",
    "CC-BY-SA-3.0": "https://creativecommons.org/licenses/by-sa/3.0/",
    "CC-BY-SA-4.0": "https://creativecommons.org/licenses/by-sa/4.0/",
}

# Plasma Mobile's own list (its README): title → (author, license)
PLASMA_FILES = {
    "Arp": ("Shell Raiser", "CC-BY-4.0"), "Crunch": ("Neyrax", "CC-BY-4.0"),
    "Elevated": ("nesdood007", "CC-BY-SA-4.0"), "Errand": ("Axel Lopez", "CC-BY-4.0"),
    "Gentle": ("Derek Lin", "CC-BY-4.0"), "Glazed": ("Ivan Kiselyov", "CC0-1.0"),
    "Lightly": ("Ivan Kiselyov", "CC0-1.0"), "Machine": ("Neyrax", "CC-BY-4.0"),
    "Miniature": ("Ivan Kiselyov", "CC0-1.0"), "Morning Rush": ("Neyrax", "CC-BY-4.0"),
    "Nightlights": ("nesdood007", "CC-BY-SA-4.0"), "On The Way": ("Ivan Kiselyov", "CC0-1.0"),
    "Progressive": ("Neyrax", "CC-BY-4.0"), "Revelation": ("nesdood007", "CC-BY-SA-4.0"),
    "Slowly": ("kde-qnebra", "CC-BY-SA-4.0"), "Spatial": ("Axel Lopez", "CC-BY-4.0"),
    "Unfamiliar": ("Shell Raiser", "CC-BY-4.0"), "Wink": ("Derek Lin", "CC-BY-4.0"),
    "Wubstep": ("Axel Lopez", "CC-BY-4.0"),
    "Awaken": ("Ivan Kiselyov", "CC0-1.0"), "Blip": ("Axel Lopez", "CC-BY-4.0"),
    "Doorbell": ("Ivan Kiselyov", "CC0-1.0"), "Pointed": ("Axel Lopez", "CC-BY-4.0"),
}
# Ocean (KDE Plasma's sound theme): file → (kind, title)
OCEAN_FILES = {
    "phone-incoming-call": ("ringtones", "Ocean"),
    "message-new-instant": ("notifications", "Ocean Message"),
    "message-new-email": ("notifications", "Ocean Mail"),
    "alarm-clock-elapsed": ("alarms", "Ocean Alarm"),
}
# titles already used by another set
RENAME = {("Plasma Mobile", "Blip"): "Blip Two"}


def fname(prefix, title):
    """'Sam's Song' → 'UbuntuSamsSong.ogg' (letters only: what the host app accepts as a default)"""
    words = "".join(ch if ch.isalpha() else " " for ch in title.replace("'", "")).split()
    return prefix + "".join(w[:1].upper() + w[1:] for w in words) + ".ogg"


def convert(src, kind, name, title, loop):
    lufs = LUFS[kind]
    m = subprocess.run(["ffmpeg", "-i", src, "-af", f"loudnorm=I={lufs}:TP=-1.5:LRA=11:print_format=json", "-f", "null", "-"],
                       capture_output=True, text=True).stderr
    j = json.loads(m[m.rindex("{"):m.rindex("}") + 1])
    norm = (f"loudnorm=I={lufs}:TP=-1.5:LRA=11:measured_I={j['input_i']}:measured_TP={j['input_tp']}:"
            f"measured_LRA={j['input_lra']}:measured_thresh={j['input_thresh']}:offset={j['target_offset']}:linear=true")
    out = os.path.join(OUT, kind, name)
    os.makedirs(os.path.dirname(out), exist_ok=True)
    meta = ["-map_metadata", "-1", "-metadata", f"title={title}"]
    if loop:
        meta += ["-metadata", "ANDROID_LOOP=true"]
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", src, "-af", norm + ",aresample=48000",
                    "-c:a", "libvorbis", "-q:a", "5", *meta, out], check=True)
    print(f"{kind}/{name}  {title}")


def git(url, commit, into):
    if not os.path.isdir(into):
        subprocess.run(["git", "init", "-q", into], check=True)
        subprocess.run(["git", "-C", into, "fetch", "-q", "--depth", "1", url, commit], check=True)
        subprocess.run(["git", "-C", into, "checkout", "-q", "FETCH_HEAD"], check=True)
    return into


def main():
    os.makedirs(WORK, exist_ok=True)
    credits = []

    # Ubuntu Touch (Canonical, CC BY-SA 3.0; "Sam's Song" by Sam Hulick)
    tgz = os.path.join(WORK, os.path.basename(UBUNTU[0]))
    if not os.path.exists(tgz):
        urllib.request.urlretrieve(UBUNTU[0], tgz)
    if hashlib.sha256(open(tgz, "rb").read()).hexdigest() != UBUNTU[1]:
        raise SystemExit("the Ubuntu Touch sounds' checksum doesn't match")
    with tempfile.TemporaryDirectory() as tmp:
        with tarfile.open(tgz) as t:
            t.extractall(tmp, filter="data")
        root = os.path.join(tmp, os.listdir(tmp)[0])
        for sub in ("ringtones", "notifications"):
            for f in sorted(os.listdir(os.path.join(root, sub))):
                title = f[:-4]
                kind = "alarms" if title.startswith("Alarm ") else sub
                name = fname("Ubuntu", title)
                convert(os.path.join(root, sub, f), kind, name, title, kind != "notifications")
                author = "Sam Hulick" if title == "Sam's Song" else "Canonical Ltd."
                credits.append((kind, name, title, "Ubuntu Touch", author, "CC-BY-SA-3.0"))

    # Plasma Mobile
    pm = git(*PLASMA, os.path.join(WORK, "plasma-mobile-sounds"))
    for sub in ("ringtones", "notifications"):
        d = os.path.join(pm, "plasma-mobile", "stereo", sub)
        for f in sorted(os.listdir(d)):
            orig = f.rsplit(".", 1)[0]
            author, lic = PLASMA_FILES[orig]
            title = RENAME.get(("Plasma Mobile", orig), orig)
            name = fname("Plasma", title)
            convert(os.path.join(d, f), sub, name, title, sub != "notifications")
            credits.append((sub, name, title, "Plasma Mobile", author, lic))

    # Ocean
    oc = git(*OCEAN, os.path.join(WORK, "ocean-sound-theme"))
    for f, (kind, title) in OCEAN_FILES.items():
        src = os.path.join(oc, "ocean", "stereo", f + ".oga")
        lic = open(src + ".license").read()
        author = lic.split("SPDX-FileCopyrightText:")[1].split("\n")[0].strip()
        author = author.split("<")[0].strip().split(" ", 1)[1]  # (the year and e-mail dropped)
        spdx = lic.split("SPDX-License-Identifier:")[1].split()[0]
        name = fname("", title)  # (its titles start with Ocean)
        convert(src, kind, name, title, kind != "notifications")
        credits.append((kind, name, title, "KDE Ocean sound theme", author, spdx))

    sources = {
        "Ubuntu Touch": UBUNTU[0],
        "Plasma Mobile": f"{PLASMA[0]} (commit {PLASMA[1][:12]})",
        "KDE Ocean sound theme": f"{OCEAN[0]} (commit {OCEAN[1][:12]})",
    }
    with open(os.path.join(OUT, "CREDITS.md"), "w") as f:
        f.write("# Sound credits\n\n"
                "The `Enz*` sounds are enzimOS's own (tools/make_sounds.py), rendered with the MuseScore General\n"
                "soundfont: FluidR3 by Frank Wen (c) 2000-02, FluidR3Mono by Michael Cowgill (c) 2014-17,\n"
                "MuseScore General by S. Christian Collins (c) 2018-19, MIT license.\n\n"
                "The others are from these sets, loudness-matched and re-encoded (Ogg Vorbis) with titles added;\n"
                "their licenses apply to them as changed here.\n\n")
        for s, url in sources.items():
            f.write(f"- {s}: {url}\n")
        f.write("\n| File | Title | Set | Author | License |\n| --- | --- | --- | --- | --- |\n")
        for kind, name, title, s, author, lic in credits:
            f.write(f"| {kind}/{name} | {title} | {s} | {author} | [{lic}]({LICENSE_URL[lic]}) |\n")
    print(f"{len(credits)} sounds; {OUT}/CREDITS.md")


if __name__ == "__main__":
    main()
