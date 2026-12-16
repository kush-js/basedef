// Serve the same installer that runs in the Windows release checks.
import script from '../../../install.ps1?raw';

export const GET = () => new Response(script, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
