// Synthetic terrain for the example Wire. No map tiles, coordinates or client renderer.
import { contours } from 'd3-contour';
import { geoPath } from 'd3-geo';

export function GET() {
  const width = 208, height = 156;
  const elevation = Array.from({ length: width * height }, (_, i) => {
    const u = i % width, v = Math.floor(i / width);
    const x = u + 4 * Math.sin(v / 8) + 2 * Math.cos((v + u) / 5) + Math.sin(v / 2);
    const y = v + 5 * Math.cos(u / 12) + 1.7 * Math.sin((u - v) / 5) + 0.9 * Math.sin(u / 2);
    const hill = (a: number, b: number, w: number, h: number) =>
      Math.exp(-(((x - a) / w) ** 2 + ((y - b) / h) ** 2));
    return 30 * hill(55, 69, 38, 46) + 26 * hill(151, 32, 43, 32)
      + 27 * hill(137, 127, 47, 37) + 20 * hill(0, 168, 63, 45)
      + 18 * hill(216, 80, 24, 46) + 10 * hill(91, -6, 31, 60)
      + 0.7 * Math.sin(y / 5 + x / 6) + 0.15 * Math.sin(u + v * 0.6);
  });
  const levels = contours().size([width, height]).thresholds(Array.from({ length: 38 }, (_, i) => i))(elevation);
  const trace = geoPath().digits(1);
  const paths = levels.map((level, i) =>
    `<path d="${trace(level) ?? ''}" stroke-opacity="${i % 5 === 0 ? 0.42 : 0.22}"/>`).join('');
  return new Response(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="1 1 206 154" preserveAspectRatio="none" stroke="#85ae94" stroke-width=".22" fill="#8dc7a1" fill-opacity=".003">${paths}</svg>`, {
    headers: { 'Content-Type': 'image/svg+xml' },
  });
}
