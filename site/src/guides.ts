// Labels are navigation copy. The page contents and headings come from docs/*.md.
export const groups = [
  { title: 'Start here', pages: [
    ['README', 'Overview'], ['getting-started', 'Getting started'], ['examples', 'Examples'],
  ] },
  { title: 'Deploy', pages: [
    ['manifest', 'Manifest'], ['deployments', 'Deploys & rollback'], ['secrets', 'Secrets'], ['control-and-ci', 'Access & CI'],
  ] },
  { title: 'Connect', pages: [
    ['networking', 'Private networking'], ['ingress', 'Ingress & TLS'], ['architecture', 'Architecture'],
  ] },
  { title: 'Operate', pages: [
    ['operations', 'Operations'], ['troubleshooting', 'Troubleshooting'], ['commands', 'CLI reference'],
  ] },
  { title: 'Contribute', pages: [
    ['development', 'Development'], ['agent-skill', 'Agent skill'],
  ] },
];
export const pages = groups.flatMap((group) => group.pages);
export const url = (name: string) => name === 'README' ? '/docs/' : `/docs/${name}/`;
