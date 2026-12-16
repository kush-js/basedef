import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'astro/config';
import { unified } from '@astrojs/markdown-remark';
import { renderMermaidSVG } from 'beautiful-mermaid';
import { visit } from 'unist-util-visit';

// Keep links usable in GitHub and the local checkout. Only the site rewrites them.
function guides() {
  return (tree, file) => {
    visit(tree, 'link', (link) => {
      const [path, hash] = link.url.split('#');
      if (['../install.sh', '../install.ps1', '../setup-ssh-host.sh', '../setup-ssh-dev.sh'].includes(path)) link.url = path.slice(2);
      else if (path.startsWith('../')) link.url = `https://github.com/kush-js/basedef/blob/main/${link.url.slice(3)}`;
      else if (/^[\w-]+\.md$/.test(path)) {
        const page = path === 'README.md' ? '' : `${path.slice(0, -3)}/`;
        link.url = `/docs/${page}${hash ? `#${hash}` : ''}`;
      } else if (path.startsWith('examples/')) link.url = `/docs/${path}`;
    });
    let heading = '';
    visit(tree, (block) => {
      if (block.type === 'heading') heading = block.children[0]?.value ?? '';
      if (block.type !== 'code' || block.lang !== 'mermaid') return;
      const svg = renderMermaidSVG(block.value, {
        bg: '#141b17', fg: '#edf2ed', accent: '#58f588', line: '#a0ada4',
        font: 'sans-serif', transparent: true, padding: 18, nodeSpacing: 38,
      });
      const name = heading.replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;');
      const data = Buffer.from(svg).toString('base64');
      block.type = 'html';
      block.value = `<figure class="diagram"><label><input type="checkbox"> Full size</label><div tabindex="0" aria-label="${name}"><img src="data:image/svg+xml;base64,${data}" alt="${name}"></div></figure>`;
    });
    // Render each tutorial's downloadable Manifest from the file we serve.
    if (['examples', 'multi-host', 'multiple-apps', 'load-balancers'].includes(file.stem)) {
      visit(tree, 'paragraph', (node, index, parent) => {
        const link = node.children[0];
        if (link?.type !== 'link' || !link.url.startsWith('/docs/examples/') || !link.url.endsWith('.yml')) return;
        const source = new URL(`..${link.url}`, import.meta.url);
        parent.children.splice(index + 1, 0, { type: 'code', lang: 'yaml', value: readFileSync(source, 'utf8').trimEnd() });
      });
    }
  };
}

export default defineConfig({
  site: 'https://basedef.sh',
  output: 'static',
  devToolbar: { enabled: false },
  vite: { server: { fs: { allow: [fileURLToPath(new URL('..', import.meta.url))] } } },
  markdown: {
    processor: unified({ remarkPlugins: [guides], smartypants: false }),
    shikiConfig: { theme: 'github-dark-default' },
  },
});
