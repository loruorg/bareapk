/** Pixels as WebGL wants them: views with the right type, and names of formats that only OpenGL ES has. */

type Gl = WebGL2RenderingContext;

/** `GL_HALF_FLOAT_OES`, which has another number than the type of version 3. */
const OLD_HALF = 0x8d61;

/** The bytes at an address as numbers of the type that WebGL asks for. */
export function pixelView(gl: Gl, bytes: Uint8Array, type: number): ArrayBufferView {
  const [Kind, size] = kindOf(gl, type);
  // An app can put its pixels at any address.
  const own = bytes.byteOffset % size === 0 ? bytes : bytes.slice();
  return new Kind(own.buffer, own.byteOffset, Math.floor(own.byteLength / size));
}

type NumberList = new (buffer: ArrayBufferLike, offset: number, count: number) => ArrayBufferView;

function kindOf(gl: Gl, type: number): [NumberList, number] {
  switch (type) {
    case gl.BYTE:
      return [Int8Array, 1];
    case gl.SHORT:
      return [Int16Array, 2];
    case gl.UNSIGNED_SHORT:
    case gl.UNSIGNED_SHORT_5_6_5:
    case gl.UNSIGNED_SHORT_4_4_4_4:
    case gl.UNSIGNED_SHORT_5_5_5_1:
    case gl.HALF_FLOAT:
    case OLD_HALF:
      return [Uint16Array, 2];
    case gl.INT:
      return [Int32Array, 4];
    case gl.UNSIGNED_INT:
    case gl.UNSIGNED_INT_2_10_10_10_REV:
    case gl.UNSIGNED_INT_10F_11F_11F_REV:
    case gl.UNSIGNED_INT_5_9_9_9_REV:
    case gl.UNSIGNED_INT_24_8:
      return [Uint32Array, 4];
    case gl.FLOAT:
      return [Float32Array, 4];
    default:
      return [Uint8Array, 1];
  }
}

export function pixelType(gl: Gl, type: number): number {
  return type === OLD_HALF ? gl.HALF_FLOAT : type;
}

/** Apps for version 2 name a format without its size. For some types WebGL wants to know it. */
export function internalFormat(gl: Gl, internal: number, type: number): number {
  const isHalf = type === gl.HALF_FLOAT || type === OLD_HALF;
  if (type === gl.FLOAT || isHalf) {
    if (internal === gl.RGBA) return isHalf ? gl.RGBA16F : gl.RGBA32F;
    if (internal === gl.RGB) return isHalf ? gl.RGB16F : gl.RGB32F;
    if (internal === gl.RG) return isHalf ? gl.RG16F : gl.RG32F;
    if (internal === gl.RED) return isHalf ? gl.R16F : gl.R32F;
  }
  if (internal === gl.RED) return gl.R8;
  if (internal === gl.RG) return gl.RG8;
  if (internal === gl.DEPTH_STENCIL) return gl.DEPTH24_STENCIL8;
  if (internal === gl.DEPTH_COMPONENT) {
    if (type === gl.FLOAT) return gl.DEPTH_COMPONENT32F;
    return type === gl.UNSIGNED_SHORT ? gl.DEPTH_COMPONENT16 : gl.DEPTH_COMPONENT24;
  }
  return internal;
}
