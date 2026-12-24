export function getServerSideProps({ query, res }) {
  if (query.cache) res.setHeader('cache-control', 'public, max-age=60');
  if (query.text) throw 'only a text';
  throw new Error('thrown by getServerSideProps');
}

export default () => <p>never</p>;
