// The page's element builders, shared by the view and the device-specific sections.
const SVG_NS = 'http://www.w3.org/2000/svg';

export type Child = Node | string | null | false;

export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<Record<'class' | 'href' | 'role' | 'aria-label' | 'aria-live' | 'download' | 'target' | 'rel' | 'src' | 'alt' | 'width' | 'height' | 'for' | 'id', string>> = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) element.setAttribute(name, value);
  for (const child of children) if (child) element.append(child);
  return element;
}

export function button(label: string, onClick: () => void, kind: 'primary' | 'secondary' = 'primary'): HTMLButtonElement {
  const element = h('button', { class: `button ${kind}` }, label);
  element.type = 'button';
  element.addEventListener('click', onClick);
  return element;
}

export function link(label: string, href: string): HTMLAnchorElement {
  return h('a', { href, target: '_blank', rel: 'noopener' }, label);
}

export function buttons(...children: Child[]): HTMLElement {
  return h('div', { class: 'buttons' }, ...children);
}

export function svgEl<K extends keyof SVGElementTagNameMap>(
  tag: K,
  props: Record<string, string> = {},
  ...children: Child[]
): SVGElementTagNameMap[K] {
  const element = (
    typeof document.createElementNS === 'function' ? document.createElementNS(SVG_NS, tag) : document.createElement(tag)
  ) as SVGElementTagNameMap[K];
  for (const [name, value] of Object.entries(props)) element.setAttribute(name, value);
  for (const child of children) if (child) element.append(child);
  return element;
}
