// The DOM operations exercised by the installer view in Node tests.
export class Element extends EventTarget {
  readonly attributes = new Map<string, string>();
  children: Array<Element | string> = [];

  constructor(readonly tag: string) { super(); }

  get className(): string { return this.attributes.get('class') ?? ''; }
  set className(value: string) { this.setAttribute('class', value); }
  get id(): string { return this.attributes.get('id') ?? ''; }
  get textContent(): string {
    return this.children.map((child) => typeof child === 'string' ? child : child.textContent).join('');
  }
  set textContent(value: string) { this.replaceChildren(...(value ? [value] : [])); }

  setAttribute(name: string, value: string) { this.attributes.set(name, value); }
  append(...children: Array<Element | string>) { this.children.push(...children); }
  replaceChildren(...children: Array<Element | string>) { this.children = children; }

  *descendants(): IterableIterator<Element> {
    for (const child of this.children) {
      if (typeof child === 'string') continue;
      yield child;
      yield* child.descendants();
    }
  }

  querySelector(selector: string): Element | null {
    const match = selector.startsWith('.')
      ? (node: Element) => node.className.split(/\s+/).includes(selector.slice(1))
      : selector.startsWith('#') ? (node: Element) => node.id === selector.slice(1) : (node: Element) => node.tag === selector;
    for (const node of this.descendants()) if (match(node)) return node;
    return null;
  }
}
