// Small DOM builders. Every node is made with createElement and text goes in as text nodes.

export function el(tag, className, ...children) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  for (const child of children) {
    if (child !== null && child !== undefined && child !== false) node.append(child);
  }
  return node;
}

// A Material Symbols glyph from /symbols/, drawn in the current text color.
export function icon(name, size) {
  const node = el("span", "icon");
  const url = `url("/symbols/${name}.svg")`;
  node.style.maskImage = url;
  node.style.webkitMaskImage = url;
  if (size) {
    node.style.width = `${size}px`;
    node.style.height = `${size}px`;
  }
  return node;
}

export function chatHref(id) {
  return `#/chat/${encodeURIComponent(id)}`;
}
