// The build makes both pages. Later one is gone, and the other throws.
export const getStaticPaths = () => ({ paths: ['/gone/deleted', '/gone/boom'], fallback: false });
export const getStaticProps = ({ params }) => {
  if (process.env.NEXT_PHASE === 'phase-production-build') return { props: { id: params.id } };
  if (params.id === 'boom') throw new Error('the CMS is down');
  return { notFound: true };
};

export default ({ id }) => <p>{id}</p>;
