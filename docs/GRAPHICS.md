# Drawing

There are two renderers. The software one (`xe-gpu/src/draw.rs`) is the
reference. The other draws on the computer's graphics card
(`xe-gpu/src/host`), through wgpu because the viewer already uses it: both
share one device, so a frame gets from the console's memory on the card to
the window without a copy through main memory.

`xe-view` uses the card if it can, `xeos boot` uses software unless told
otherwise; `--renderer gpu|software` chooses. The kernel's EDRAM test while
booting is always drawn in software, since it compares exact pixels and ends
the boot with E74.

## EDRAM on the card

A 10 MB buffer holds EDRAM with the console's own bit layout. Render targets
are ordinary host targets that act as caches of its 5 KB tiles. When a draw, a
resolve or a clear sees a tile through another base, pitch, sample count or
format, the tile goes back to the buffer as bits and is read from there.

Games look at the same tiles in several formats, and going through the bits
gets every such case right without special ones. The alternative is to do
blending and depth tests in the pixel shader, straight in the buffer. That
would be exact, but needs ordered access between pixels, which wgpu does not
offer, and gives up the card's own blending and depth hardware.

## Memory

The card has a copy of the console's 512 MB, with a state for each 4 KB page.
A resolve writes only the card's copy, and the page is read back when a
processor or a device looks at it. So devices must reach memory through
`xe-machine/src/dma.rs`, never through `Soc::ram` directly.

## Where the card's picture differs

`xeos boot --compare DIR` plays the draws of a run through both renderers.
Known causes of differences:

- Samples lie elsewhere in a pixel with 2x and 4x antialiasing, so edges come
  out up to one sample different. This is nearly all of what can be seen.
- The card's texture filter has 8 bits of fraction: gradients differ by 1.
- Colours exactly between two steps may round the other way.
- 10:10:10:2 float targets keep more range and precision, alpha included, until
  the tile is stored. Blending sees that.
- In half float targets, values with the highest exponent are not kept.

A draw that blends with both the constant colour and the constant alpha, or
whose front and back stencil masks or references differ, is drawn in software,
which is slow.

## Counting samples

Games ask how many samples a draw put on screen. The driver fills a place in
memory with 0xFFFF_FFED, names it in register 0x2325, and sends packet 0x5B
before and after the draws. It then waits without end for the first of the
numbers to change. There are eight, little endian: total, failed depth, passed,
failed stencil, each for both halves of EDRAM. **Tradeoff:** only the
number that passed is filled in, all of it in the first half; the others are 0.

The card counts from the first time a game asks, because its queries cost time.
It sends each count back by itself: games read one every frame, and that must
not wait for later drawing or bring the pictures in memory along.

Missing in both: anisotropic filtering, shader memory export, polygon offset.
