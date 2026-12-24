import { DatabaseSync } from 'node:sqlite';

let db;
/** A database in memory with 5,000 orders, made on first use. */
export function orders() {
  if (db) return db;
  db = new DatabaseSync(':memory:');
  db.exec('create table orders (id integer primary key, customer text, cents integer, state text); create index by_state on orders (state)');
  const insert = db.prepare('insert into orders (customer, cents, state) values (?, ?, ?)');
  db.exec('begin');
  for (let i = 0; i < 5000; i++) insert.run(`Customer ${i % 700}`, (i * 7919) % 100000, ['open', 'paid', 'sent'][i % 3]);
  db.exec('commit');
  return db;
}
