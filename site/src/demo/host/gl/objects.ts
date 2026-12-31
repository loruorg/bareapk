/** OpenGL ES has numbers where WebGL has objects. */

export class Names<T extends object> {
  readonly #make: () => T | null;
  readonly #all = new Map<number, T>();
  readonly #names = new WeakMap<T, number>();
  #last = 0;

  constructor(make: () => T | null) {
    this.#make = make;
  }

  /** A number for an object, 0 for none. */
  add(object: T | null): number {
    if (!object) return 0;
    this.#last++;
    this.#set(this.#last, object);
    return this.#last;
  }

  #set(name: number, object: T): void {
    this.#all.set(name, object);
    this.#names.set(object, name);
  }

  make(): number {
    return this.add(this.#make());
  }

  has(name: number): boolean {
    return this.#all.has(name);
  }

  /** The object with this name. Apps may choose a name that nobody gave them, and get an object for it when they bind it. */
  bound(name: number): T | null {
    const known = this.#all.get(name);
    if (known || name === 0) return known ?? null;
    const made = this.#make();
    if (made) {
      this.#set(name, made);
      this.#last = Math.max(this.#last, name);
    }
    return made;
  }

  get(name: number): T | null {
    return this.#all.get(name) ?? null;
  }

  take(name: number): T | null {
    const object = this.get(name);
    this.#all.delete(name);
    return object;
  }

  nameOf(object: unknown): number {
    return typeof object === "object" && object !== null ? (this.#names.get(object as T) ?? 0) : 0;
  }
}

/** A program with the places of its uniforms, which are numbers for the app. */
export class Program {
  readonly object: WebGLProgram;
  readonly #places = new Map<string, number>();
  #uniforms: (WebGLUniformLocation | null | undefined)[] = [];
  #texts: string[] = [];
  #isRead = false;

  constructor(object: WebGLProgram) {
    this.object = object;
  }

  link(gl: WebGL2RenderingContext): void {
    gl.linkProgram(this.object);
    this.#isRead = false;
  }

  /** Gives numbers to all uniforms, when the app asks for the first one. Those of a list follow each other. */
  #read(gl: WebGL2RenderingContext): void {
    if (this.#isRead) return;
    this.#isRead = true;
    this.#places.clear();
    this.#uniforms = [];
    this.#texts = [];
    const count = gl.getProgramParameter(this.object, gl.LINK_STATUS)
      ? Number(gl.getProgramParameter(this.object, gl.ACTIVE_UNIFORMS))
      : 0;
    for (let i = 0; i < count; i++) {
      const info = gl.getActiveUniform(this.object, i);
      // Uniforms of blocks have no place.
      if (!info || gl.getUniformLocation(this.object, info.name) === null) continue;
      const list = info.name.endsWith("[0]") ? info.name.slice(0, -3) : undefined;
      if (list !== undefined) this.#places.set(list, this.#texts.length);
      for (let k = 0; k < info.size; k++) {
        const name = list === undefined ? info.name : `${list}[${k}]`;
        this.#places.set(name, this.#texts.length);
        this.#texts.push(name);
      }
    }
  }

  place(gl: WebGL2RenderingContext, name: string): number {
    this.#read(gl);
    return this.#places.get(name) ?? -1;
  }

  uniform(gl: WebGL2RenderingContext, place: number): WebGLUniformLocation | null {
    const text = this.#texts[place];
    if (text === undefined) return null;
    let known = this.#uniforms[place];
    if (known === undefined) {
      known = gl.getUniformLocation(this.object, text);
      this.#uniforms[place] = known;
    }
    return known;
  }
}
