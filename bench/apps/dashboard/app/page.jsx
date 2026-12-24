import { cookies } from 'next/headers';
import { Suspense } from 'react';
import { orders } from '../lib/db';

function Totals() {
  const rows = orders().prepare('select state, count(*) as n, sum(cents) as cents from orders group by state').all();
  return <dl>{rows.map((r) => <div key={r.state}><dt>{r.state}</dt><dd>{r.n} orders, {(r.cents / 100).toFixed(2)}</dd></div>)}</dl>;
}

async function Orders({ state, page }) {
  const rows = orders().prepare('select * from orders where state = ? order by id limit 50 offset ?').all(state, page * 50);
  return (
    <table>
      <tbody>
        {rows.map((r) => <tr key={r.id}><td>{r.id}</td><td>{r.customer}</td><td>{(r.cents / 100).toFixed(2)}</td><td>{r.state}</td></tr>)}
      </tbody>
    </table>
  );
}

export default async function Dashboard({ searchParams }) {
  const { state = 'open', page = '0' } = await searchParams;
  const user = (await cookies()).get('user')?.value ?? 'guest';
  return (
    <>
      <h1>Orders for {user}</h1>
      <Totals />
      <Suspense fallback={<p>Loading</p>}><Orders state={state} page={Number(page)} /></Suspense>
    </>
  );
}
