// Serve the audited script from the repository root verbatim.
import script from '../../../install.sh?raw';

export const GET = () => new Response(script, { headers: { 'Content-Type': 'text/plain' } });
