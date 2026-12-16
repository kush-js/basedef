// Serve the same Host installer embedded in the native CLI.
import script from '../../../setup-ssh-host.sh?raw';

export const GET = () => new Response(script, { headers: { 'Content-Type': 'text/plain' } });
