const OPEN_ERROR = 'Não deu para abrir essa imagem. Use PNG, JPEG, GIF ou WebP.';

/** Reduz a imagem no navegador. `square` corta pelo centro; senão mantém a proporção. */
export async function shrink(file: File, size: number, square: boolean): Promise<File> {
  const bitmap = await createImageBitmap(file).catch(() => { throw new Error(OPEN_ERROR); });
  const { width, height } = bitmap;
  const canvas = document.createElement('canvas');
  const side = Math.min(width, height);
  const scale = Math.min(1, size / (square ? side : Math.max(width, height)));
  canvas.width = Math.max(1, Math.round((square ? side : width) * scale));
  canvas.height = Math.max(1, Math.round((square ? side : height) * scale));
  const [x, y] = square ? [(width - side) / 2, (height - side) / 2] : [0, 0];
  canvas.getContext('2d')!.drawImage(bitmap, x, y, square ? side : width, square ? side : height, 0, 0, canvas.width, canvas.height);
  bitmap.close();
  const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/webp', 0.9));
  if (!blob) throw new Error(OPEN_ERROR);
  return new File([blob], 'imagem');
}

/** GIF pequeno vai inteiro, para não perder a animação. */
export const emojiImage = (file: File) =>
  file.type === 'image/gif' && file.size <= 512 * 1024 ? Promise.resolve(file) : shrink(file, 128, false);
