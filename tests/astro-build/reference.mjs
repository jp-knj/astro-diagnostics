// Compare the DOM a browser would parse, including duplicate attributes.
import { readFile } from "node:fs/promises";
import { parse } from "parse5";

const document = parse(await readFile(new URL("dist/index.html", import.meta.url), "utf8"));
function* nodes(root) {
  yield root;
  for (const child of root.childNodes ?? []) yield* nodes(child);
}

const result = [];
for (const node of nodes(document)) {
  const attrs = Object.fromEntries((node.attrs ?? []).map(a => [a.name, a.value]));
  switch (node.tagName) {
    case "h1":
    case "h2":
      result.push([node.tagName, node.childNodes[0]?.value]);
      break;
    case "a":
      result.push([node.tagName, node.parentNode.tagName, attrs.id, attrs.href]);
      break;
    case "img":
      result.push([node.tagName, attrs.src, attrs.alt, attrs.width, attrs.height]);
      break;
  }
}
console.log(JSON.stringify(result));
