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

export function chatHref(id, messageId) {
  const chat = `#/chat/${encodeURIComponent(id)}`;
  return messageId ? `${chat}/${encodeURIComponent(messageId)}` : chat;
}

// The children of `parent` as a list that is drawn again and again: `items` are
// `{ id, shown, build }`, and an item that shows the same (`shown`, compared as JSON) keeps its
// node. That node also stays in the page while others come and go: taken out, it would lose its
// text selection, a touch on it and a playing video.
export function keyedChildren(parent) {
  let kept = new Map();
  return {
    draw(items) {
      const drawn = new Map();
      for (const { id, shown, build } of items) {
        const key = JSON.stringify(shown);
        const old = kept.get(id);
        drawn.set(id, old && old.key === key ? old : { key, node: build() });
      }
      kept = drawn;
      const nodes = new Set([...kept.values()].map(({ node }) => node));
      for (const child of [...parent.childNodes]) if (!nodes.has(child)) child.remove();
      let next = parent.firstChild;
      for (const node of nodes) {
        if (node === next) next = next.nextSibling;
        else parent.insertBefore(node, next);
      }
    },
    node: (id) => kept.get(id)?.node,
    // Builds one item again at the next `draw`, or all of them.
    forget(id) {
      if (id === undefined) kept.clear();
      else kept.delete(id);
    },
  };
}
