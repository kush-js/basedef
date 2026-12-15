// Download the same YAML validated by the CLI, without a runtime file server.
export function getStaticPaths() {
  const examples = import.meta.glob('../../../../../docs/examples/*.yml', {
    eager: true, query: '?raw', import: 'default',
  });
  return Object.entries(examples).map(([path, contents]) => ({
    params: { file: path.split('/').pop() }, props: { contents },
  }));
}

export const GET = ({ props }) => new Response(props.contents, { headers: { 'Content-Type': 'application/yaml' } });
