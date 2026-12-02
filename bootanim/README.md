# enzimOS boot animation

`python3 gen.py` renders `build/` (desc.txt + part0/1/2, 1080×1080 grayscale PNG frames, 30 fps);
zip it **stored** (`cd build && zip -q0r ../bootanimation.zip desc.txt part0 part1 part2`) and copy to
`magisk_module/system/product/media/bootanimation.zip` (Magisk overlays /product/media at boot).

- part0 (1.4 s, once): the sphere gathers from its particles, "POWERED BY ENZIMOS" fades in
- part1 (2 s, loops until boot completes): the particles shimmer
- part2 (0.5 s, played to the end): fade out

Sources: `src/` rendered from the enzim_icons repository's `brand/` folder (rsvg-convert, white mark / stacked
lockup) and Inter Light. Test without rebooting (as root, `su -mm`): bind-mount the zip over
/product/media/bootanimation.zip (chcon u:object_r:system_file:s0 first), `setprop service.bootanim.exit 0;
start bootanim`, then `setprop service.bootanim.exit 1; stop bootanim; umount …`.

Only the Android boot animation can change this way. The bootloader logo / unlocked-bootloader
warning before it lives in the bootloader's `logo` partition, shared with the primary slot, so it isn't
touched.
