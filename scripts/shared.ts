// What the scripts that run consoles have in common.
import { createServer } from "node:net";
import { inflateSync } from "node:zlib";

export type Picture = { width: number; height: number; rgba: Uint8Array };

/** Wait until no other run is on. The system gives the port back even if one is killed. */
export async function turn() {
  const PORT = 36036;
  for (let told = false; ; told = true) {
    const server = createServer();
    const free = await new Promise<boolean>((done, broken) => {
      server.once("error", (e: NodeJS.ErrnoException) => (e.code === "EADDRINUSE" ? done(false) : broken(e)));
      server.listen({ host: "127.0.0.1", port: PORT, exclusive: true }, () => done(true));
    });
    if (free) return server.unref();
    if (!told) console.log("Waiting for another run to end.");
    await Bun.sleep(1000);
  }
}

/** Read a PNG as xeos writes it. */
export async function read(path: string): Promise<Picture> {
  const file = Buffer.from(await Bun.file(path).arrayBuffer());
  const [width, height] = [file.readUInt32BE(16), file.readUInt32BE(20)];
  if (file.readUInt16BE(24) !== 0x806) throw new Error(`${path} is no picture made by xeos`);
  const parts: Buffer[] = [];
  for (let at = 8; at < file.length; ) {
    const length = file.readUInt32BE(at);
    if (file.toString("latin1", at + 4, at + 8) === "IDAT") parts.push(file.subarray(at + 8, at + 8 + length));
    at += length + 12;
  }
  const data = inflateSync(Buffer.concat(parts));
  const line = 4 * width;
  const rgba = new Uint8Array(line * height);
  for (let y = 0; y < height; y++) {
    const from = y * (line + 1);
    const to = y * line;
    const filter = data[from];
    for (let x = 0; x < line; x++) {
      const left = x < 4 ? 0 : rgba[to + x - 4];
      const up = y ? rgba[to + x - line] : 0;
      const corner = x < 4 || !y ? 0 : rgba[to + x - line - 4];
      const guess =
        filter === 0 ? 0 : filter === 1 ? left : filter === 2 ? up : filter === 3 ? (left + up) >> 1 : paeth(left, up, corner);
      rgba[to + x] = data[from + 1 + x] + guess;
    }
  }
  return { width, height, rgba };
}

function paeth(left: number, up: number, corner: number) {
  const [a, b, c] = [Math.abs(up - corner), Math.abs(left - corner), Math.abs(left + up - 2 * corner)];
  return a <= b && a <= c ? left : b <= c ? up : corner;
}
