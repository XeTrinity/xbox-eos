const LARGEST = { width: 600, height: 800 };

/** Let the user choose a picture. Null if they choose none. */
export function pickPicture() {
  return new Promise<File | null>((done) => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "image/*";
    input.onchange = () => done(input.files?.[0] ?? null);
    input.oncancel = () => done(null);
    input.click();
  });
}

/** Any picture as a PNG in base64, no larger than a cover is ever shown. */
export async function toCover(file: File) {
  const picture = await createImageBitmap(file).catch(() => {
    throw new Error(`${file.name} is not a picture that can be read.`);
  });
  const scale = Math.min(1, Math.max(LARGEST.width / picture.width, LARGEST.height / picture.height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(picture.width * scale);
  canvas.height = Math.round(picture.height * scale);
  const to = canvas.getContext("2d")!;
  to.imageSmoothingQuality = "high";
  to.drawImage(picture, 0, 0, canvas.width, canvas.height);
  return canvas.toDataURL("image/png").split(",")[1]!;
}
