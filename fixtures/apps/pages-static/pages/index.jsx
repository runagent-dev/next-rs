import { useEffect } from 'react';

export default function Home() {
  useEffect(() => {
    navigator.serviceWorker.register(new URL('../lib/worker', import.meta.url));
  }, []);
  return <p>static home</p>;
}
