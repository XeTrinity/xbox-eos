# Drawing

The software renderer (`xe-gpu/src/draw.rs`) is the reference. The other one draws on the graphics
card (`xe-gpu/src/host`) through wgpu, and shares its device with the viewer, so a frame gets to the
window without a copy through main memory. The kernel's EDRAM test while booting is always drawn in
software: it compares exact pixels and ends the boot with E74.

## EDRAM on the card

A 10 MB buffer holds EDRAM with the console's own bit layout. Render targets are ordinary host
targets that act as caches of its 5 KB tiles. When a draw, a resolve or a clear sees a tile through
another base, pitch, sample count or format, the tile goes back to the buffer as bits and is read
from there. Games look at the same tiles in several formats, and this gets every such case right.

A draw takes all tiles in the rows it may touch. Halo 3 clears small parts of EDRAM with rectangles and
leaves the scissor open, which took nearly all tiles from other surfaces, and putting those back was
half of the card's work. So for a few rectangles with simple shaders, the corners are worked out first
and only the rows between them are taken.

**Tradeoff:** blending and depth tests in the pixel shader, straight in the buffer, would be exact.
But that needs ordered access between pixels, which wgpu does not offer.

Depth is the exception. The card has it in 32 bits and EDRAM in 24, and a game that draws a surface
again to add light wants exactly the depth it left. So a second buffer keeps the card's own value for
each word. It counts only while it still rounds to the 24 bits in EDRAM. A clear sets it aside, because
Halo 4 clears depth and then draws its own copy back as colour: once other bits are in the word, it
counts again. Where something else was drawn in between, only the bits are left. Float depth then
comes back as the end of what rounds to them that makes the draw's test come out as on the console,
and again from the bits when a draw compares the other way.

## Memory

The card has a copy of the console's 512 MB, with a state for each 4 KB page. A resolve writes only
the card's copy, and the page is read back when a processor or a device looks at it. So devices must
reach memory through `xe-machine/src/dma.rs`, never through `Soc::ram`.

A read has to wait for everything drawn before it. Skate 3 looks in every frame at a tiny picture it
drew in the one before, and lost 5 to 10 ms to the draws in between. So a page that was read once is
copied back right after each later resolve to it, until nobody has read it for some time.

## Shaders that write to memory

Shaders can write to memory (memory export). Halo 4 does so for faces, skin and particles, in vertex
shaders. The card runs such a shader in a compute pass, once for each vertex
(`xe-gpu/src/host/stream.wgsl`), and then does the draw as usual.

Halo: Reach works out in pixel shaders where raindrops hit the ground, and draws a splash there. A
pixel shader writes while the picture is drawn, and each such draw gets a render pass of its own,
because the next one may read what it wrote. A card that cannot write to memory there leaves these
draws to the software renderer. Killed pixels write nothing. Pixels that fail the depth test do write,
as on a graphics card; what the console does with them is not known, and Xenia does the same.

- The game says in shader constants where it writes, so all of those ranges count as changed on the
  card. Halo 4 has a buffer that begins and ends in the middle of a page, with variables of its own
  around it that it uses in every frame. So for a page that was written in part it is known which
  part, and the rest can be used without waiting for the card.
- Halo 4 updates particles with more than 100 draws in a row that write to memory and otherwise only
  count samples of a point that never moves. Changing between compute and render passes each time
  took the card longer than the rest of the picture. So the writes of such draws go first.
- Modern Warfare 3 moves its textures around in memory while it plays, with many small draws of points
  that each copy 64 bytes. Without them the textures stay mixed up for good: characters turn green,
  smoke has stripes and walls are full of blocks. A saved state keeps that damage, whatever version
  plays it on. Such writes go before earlier draws that do not read what they change.
- It also uses that memory for something else some frames later. The console then had to wait for the
  card each time. Once that has happened, everything such draws write is copied back ahead of time.
- Branches in shaders become a list of blocks that is gone through in order, and those that jump ahead
  wait. As a `switch` in a loop, a card goes through the same instructions once for each vertex.

## Polygon offset

The part that goes with a polygon's slope is worked out in the vertex shader. wgpu makes it part of
the pipeline, and Halo: Reach has another slope for almost every decal: it built more than 80,000
pipelines where about 500 do, and used up the computer's memory.

## Hardware facts

- A coordinate exactly between two texels means the second. Graphics cards were seen to pick either,
  so fetches without a filter are moved by 1/512 of a texel.
- A position with a w of 0 lies as far out as coordinates go, except where it is 0 itself. Halo: Reach
  fills a surface with a rectangle like that. This follows from what the game expects, not from a
  description of the hardware.
- **Streams.** A constant describes where a shader writes. Word 0 has the address in dwords and 1 in
  the top two bits, word 1 the number of the first element, word 2 the endianness (bits 0 to 2),
  format (8 to 13), kind of number (16 to 18) and whether red and blue change places (19), word 3 how
  many elements there are. Export 32 takes the constant with the number of an element added to y,
  exports 33 to 37 that element and the four after it. This comes from Xenia's description of memory
  export.
- **Copies have a kind of number too,** in bits 13 to 15 of register 0x231B, as streams do. Call of Duty:
  Black Ops II copies its glow with 2048 for a brightness of 1, as whole numbers. Stored as fractions, all
  but black came back as white, and the picture was plain cream. Only copies that convert follow it: raw
  ones (bits 20 and 21 of 0x2318 are 0) may name a kind as well, as the game does when it copies depth. The
  places of the bits come from Xenia's register description, the rest from what the game expects.
- A texture format with fewer than four components repeats its last one in those it lacks. This comes
  from Xenia's tables of formats.
- **Rows that are not tiled.** The constant says how long the rows of a texture's first level are, and
  they can be any multiple of 32 blocks: Call of Duty: Black Ops II keeps its films in rows of 1920 bytes.
  Those of smaller levels are as long as the level is wide, rounded up to a multiple of 256 bytes. The slices
  of a volume follow each other without gaps. This comes from Xenia's texture layout, and the films bear
  out the first part.
- **Counting samples.** The driver fills a place in memory with 0xFFFF_FFED, names it in register
  0x2325, and sends packet 0x5B before and after the draws. It then waits without end for the first
  number to change. There are eight, little endian: total, failed depth, passed, failed stencil, each
  for both halves of EDRAM. **Tradeoff:** only the number that passed is filled in, all of it in the
  first half; the others are 0. The card counts from the first time a game asks, because its queries
  cost time, and sends each count back by itself: games read one every frame, and that must not wait
  for later drawing.

## Where the card's picture differs

`xeos boot --compare DIR` plays the draws of a run through both renderers. Known causes:

- Samples lie elsewhere in a pixel with 2x and 4x antialiasing, so edges come out up to one sample
  different. This is nearly all of what can be seen.
- The lowest bits of depth and of half floats differ. Where a game copies depth as a colour, the
  report counts them as large differences.
- Two surfaces that lie in the same place can have depths that are equal in 24 bits and not on the
  card. In the first room of Halo 4, a patch of the floor stays dark where the software renderer
  lights it. Rounding in the pixel shader would fix it, but then the card could not skip hidden
  pixels before running it.
- The card's texture filter has 8 bits of fraction: gradients differ by 1.
- Colours exactly between two steps may round the other way.
- 10:10:10:2 float targets keep more range and precision, alpha included, until the tile is stored.
  Blending sees that.
- In half float targets, values with the highest exponent are not kept.

A draw that blends with both the constant colour and the constant alpha, or whose front and back
stencil masks or references differ, is drawn in software, which is slow. So is one with two colours
for the same surface, unless the second replaces the first or both are added to what is there. Halo 3
adds two for faces. The pixel shader sums those, because a card takes a surface only once. They are
rounded together then, where the console rounds after each.
