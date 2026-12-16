// Serve the same developer installer embedded in the native CLI.
import script from '../../../setup-ssh-dev.sh?raw';

export const GET = () => new Response(script, { headers: { 'Content-Type': 'text/plain' } });
