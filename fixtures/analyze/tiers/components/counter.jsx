'use client';

import { useEffect, useState } from 'react';

export default function Counter({ start }) {
  const [n, setN] = useState(start);
  useEffect(() => {
    document.title = String(n);
  }, [n]);
  return <button onClick={() => setN(n + 1)}>{n}</button>;
}
