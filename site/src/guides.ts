// Labels are navigation copy. The page contents and headings come from docs/*.md.
export const groups = [
  { title: 'Start here', pages: [
    ['README', 'Overview'], ['key-concepts', 'Key concepts'],
    ['quick-reference', 'CLI quick reference'],
    ['getting-started', 'Getting started'], ['first-deploy', 'First Deploy'],
    ['multiple-apps', 'Multiple applications'], ['multi-host', 'Three-Host lab'],
    ['examples', 'Examples'], ['kamal', 'Moving from Kamal'],
  ] },
  { title: 'Configuration', pages: [
    ['project-layout', 'Project layout'], ['project', 'Init, setup & apply'],
    ['manifest', 'Manifest reference'], ['hosts', 'Hosts, Sites & SSH'],
    ['destinations', 'Destinations & aliases'], ['services', 'Services & workers'],
    ['accessories', 'Accessories'], ['environment', 'Environment & files'],
  ] },
  { title: 'Deploy', pages: [
    ['deployments', 'Deploys & rollback'], ['builders', 'Builders'], ['registry', 'Registry access'],
    ['hooks', 'Hooks'], ['rollout', 'Rolling Deploys'], ['health', 'Health & recovery'],
  ] },
  { title: 'Private network', pages: [
    ['networking', 'Wire & Callsigns'], ['wire-join', 'Join from a laptop'],
    ['iroh', 'iroh'], ['wireguard', 'WireGuard'],
    ['tailscale', 'Tailscale & Headscale'],
  ] },
  { title: 'Public traffic', pages: [
    ['ingress', 'Ingress & TLS'], ['certificates', 'Certificates'], ['cloudflare', 'Cloudflare'],
    ['load-balancers', 'Load balancing'],
  ] },
  { title: 'Access & secrets', pages: [
    ['opkssh', 'opkssh & Pigeons'], ['control-and-ci', 'Control & CI'],
    ['access-policy', 'Controller grants'], ['ci-recipes', 'CI workflows'],
    ['secrets', 'Secret sources'], ['deadbolt', 'Set up Deadbolt'],
    ['secret-providers', 'Vaults & 1Password'],
  ] },
  { title: 'Operations', pages: [
    ['operations', 'Operating a Base'], ['logging', 'Logs & exec'], ['telemetry', 'Log export & OTel'],
    ['recovery', 'Failure recovery'],
    ['upgrading', 'Upgrading'], ['troubleshooting', 'Troubleshooting'],
  ] },
  { title: 'Reference', pages: [
    ['commands', 'CLI reference'], ['architecture', 'Architecture'], ['agent-skill', 'Agent skill'],
    ['development', 'Development'],
  ] },
];
export const pages = groups.flatMap((group) => group.pages);
export const url = (name: string) => name === 'README' ? '/docs/' : `/docs/${name}/`;
