import { renderToString } from 'react-dom/server';

// `react-dom` has a file of its own for Bun.
export function getServerSideProps() {
  return { props: { html: renderToString(<b>made with react-dom/server</b>) } };
}

export default ({ html }) => <p>{html}</p>;
