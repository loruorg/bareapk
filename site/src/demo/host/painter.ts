/** Puts the pictures of the program on a canvas, and sends only the part that changed to the graphics card. */

import type { Buffer } from "./screen.ts";

/** What a canvas of a page and one of a worker have in common. */
export interface Canvas extends EventTarget {
  width: number;
  height: number;
  getContext(kind: "webgl2", options?: WebGLContextAttributes): WebGL2RenderingContext | null;
  getContext(kind: "2d"): Pick<CanvasImageData, "putImageData"> | null;
}

export interface Painter {
  /** `memory` is the whole linear memory. A picture of a new size is new everywhere. */
  paint(memory: Uint8Array, picture: Buffer): void;
}

const vertex = (isUpward: boolean) => `#version 300 es
out vec2 at;
void main() {
  vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2.0;
  at = vec2(corner.x, ${isUpward ? "corner.y" : "1.0 - corner.y"});
  gl_Position = vec4(corner * 2.0 - 1.0, 0.0, 1.0);
}`;
const FRAGMENT = `#version 300 es
precision mediump float;
uniform sampler2D picture;
in vec2 at;
out vec4 color;
void main() { color = texture(picture, at); }`;

function shader(gl: WebGL2RenderingContext, kind: number, text: string): WebGLShader {
  const made = gl.createShader(kind);
  if (!made) throw new Error("the graphics card gives no shader");
  gl.shaderSource(made, text);
  gl.compileShader(made);
  return made;
}

class CardPainter implements Painter {
  readonly #canvas: Canvas;
  readonly #gl: WebGL2RenderingContext;
  readonly #isUpward: boolean;
  /** Not every browser reads shared memory here. Then the changed part goes through a copy. */
  #copies = false;
  #isNew = true;
  #texture: WebGLTexture | undefined;
  /** Belongs to this side until the next one comes. */
  #last: { memory: Uint8Array; picture: Buffer } | undefined;

  constructor(canvas: Canvas, gl: WebGL2RenderingContext, isUpward: boolean) {
    this.#canvas = canvas;
    this.#gl = gl;
    this.#isUpward = isUpward;
    this.#prepare();
    canvas.addEventListener("webglcontextlost", (event) => event.preventDefault());
    canvas.addEventListener("webglcontextrestored", () => {
      this.#texture = undefined;
      this.#prepare();
      // An app that stands still gives no new picture.
      if (this.#last) this.paint(this.#last.memory, this.#last.picture);
    });
  }

  #prepare(): void {
    const gl = this.#gl;
    const program = gl.createProgram();
    gl.attachShader(program, shader(gl, gl.VERTEX_SHADER, vertex(this.#isUpward)));
    gl.attachShader(program, shader(gl, gl.FRAGMENT_SHADER, FRAGMENT));
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS) && !gl.isContextLost()) {
      throw new Error(`the graphics card refuses a program: ${gl.getProgramInfoLog(program)}`);
    }
    gl.useProgram(program);
    this.#isNew = true;
  }

  paint(memory: Uint8Array, picture: Buffer): void {
    const gl = this.#gl;
    this.#last = { memory, picture };
    if (gl.isContextLost()) return;
    const { width, height } = picture;
    if (this.#isNew || width !== this.#canvas.width || height !== this.#canvas.height) {
      this.#canvas.width = width;
      this.#canvas.height = height;
      gl.viewport(0, 0, width, height);
      if (this.#texture) gl.deleteTexture(this.#texture);
      this.#texture = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, this.#texture);
      gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, width, height);
      for (const name of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER])
        gl.texParameteri(gl.TEXTURE_2D, name, gl.NEAREST);
      for (const name of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) {
        gl.texParameteri(gl.TEXTURE_2D, name, gl.CLAMP_TO_EDGE);
      }
      this.#isNew = false;
      this.#upload(memory, { ...picture, left: 0, top: 0, right: width, bottom: height });
    } else if (picture.right > picture.left && picture.bottom > picture.top) {
      this.#upload(memory, picture);
    }
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  #upload(memory: Uint8Array, { address, stride, left, top, right, bottom }: Buffer): void {
    const gl = this.#gl;
    const [width, height] = [right - left, bottom - top];
    const start = address + top * stride + left * 4;
    const send = (pixels: Uint8Array, at: number, row: number) => {
      gl.pixelStorei(gl.UNPACK_ROW_LENGTH, row / 4);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, left, top, width, height, gl.RGBA, gl.UNSIGNED_BYTE, pixels, at);
    };
    if (!this.#copies) {
      try {
        send(memory, start, stride);
        return;
      } catch (error) {
        if (!(error instanceof TypeError)) throw error;
        this.#copies = true;
      }
    }
    send(rows(memory, start, stride, width, height), 0, width * 4);
  }
}

/** For browsers without WebGL 2. */
class PlainPainter implements Painter {
  readonly #canvas: Canvas;
  readonly #context: Pick<CanvasImageData, "putImageData">;

  constructor(canvas: Canvas, context: Pick<CanvasImageData, "putImageData">) {
    this.#canvas = canvas;
    this.#context = context;
  }

  paint(memory: Uint8Array, picture: Buffer): void {
    const { address, width, height, stride } = picture;
    let { left, top, right, bottom } = picture;
    if (width !== this.#canvas.width || height !== this.#canvas.height) {
      this.#canvas.width = width;
      this.#canvas.height = height;
      [left, top, right, bottom] = [0, 0, width, height];
    }
    if (right <= left || bottom <= top) return;
    const pixels = rows(memory, address + top * stride + left * 4, stride, right - left, bottom - top);
    this.#context.putImageData(new ImageData(new Uint8ClampedArray(pixels.buffer), right - left), left, top);
  }
}

/** A copy of a part of a picture, without gaps between its rows. */
function rows(
  memory: Uint8Array,
  start: number,
  stride: number,
  width: number,
  height: number,
): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    const from = start + y * stride;
    out.set(memory.subarray(from, from + width * 4), y * width * 4);
  }
  return out;
}

/** `isUpward` for pictures that have their lowest row first. Nothing without WebGL 2. */
export function cardPainterFor(canvas: Canvas, isUpward: boolean): Painter | undefined {
  const card = canvas.getContext("webgl2", { alpha: true, premultipliedAlpha: true, antialias: false, depth: false });
  return card ? new CardPainter(canvas, card, isUpward) : undefined;
}

export function painterFor(canvas: Canvas): Painter {
  const painter = cardPainterFor(canvas, false);
  if (painter) return painter;
  const plain = canvas.getContext("2d");
  if (!plain) throw new Error("the browser gives no way to draw on a canvas");
  return new PlainPainter(canvas, plain);
}
