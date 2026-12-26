/** Makes pictures ready to send: smaller when they are large, and as JPEG when a browser can read the format but models can't. */

const LONGEST_SIDE = 2576;
const LARGE_BYTES = 3 * 1024 * 1024;
const LARGE_PIXELS = 4096;
const PHOTO = /\.(?:heic|heif)$/i;
/** These lose something as a JPEG: movement, sharp edges at any size, or a transparent background. */
const KEEP = /^image\/(?:gif|svg\+xml|webp)$/;

export function isPicture(file: File): boolean {
  return file.type.startsWith("image/") || /\.(?:png|jpe?g|webp|gif|svg|heic|heif)$/i.test(file.name);
}

/** The picture to upload. The same file when there is nothing to gain, or when this browser can't read it. */
export async function readyPicture(file: File): Promise<File> {
  const photo = PHOTO.test(file.name) || /^image\/hei[cf]$/.test(file.type);
  if (KEEP.test(file.type)) return file;
  let picture: ImageBitmap;
  try {
    picture = await createImageBitmap(file);
  } catch {
    return file; // Chrome can't read HEIC. The daemon converts it then.
  }
  const { width, height } = picture;
  const longest = Math.max(width, height);
  if (!photo && file.size <= LARGE_BYTES && longest <= LARGE_PIXELS) {
    picture.close();
    return file;
  }
  const scale = Math.min(1, LONGEST_SIDE / longest);
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(width * scale);
  canvas.height = Math.round(height * scale);
  const context = canvas.getContext("2d");
  if (context) {
    context.fillStyle = "#fff"; // A JPEG has no transparency, and black would hide dark text.
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.drawImage(picture, 0, 0, canvas.width, canvas.height);
  }
  picture.close();
  const jpeg = context && (await new Promise<Blob | null>((done) => canvas.toBlob(done, "image/jpeg", 0.88)));
  if (!jpeg || (!photo && jpeg.size >= file.size)) return file;
  return new File([jpeg], `${file.name.replace(/\.[^.]*$/, "") || "picture"}.jpg`, { type: "image/jpeg" });
}
