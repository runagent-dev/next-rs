import { preload } from 'react-dom';

export default function Preload() {
  preload('/a.woff2', { as: 'font', crossOrigin: '' });
  return <p>preload</p>;
}
