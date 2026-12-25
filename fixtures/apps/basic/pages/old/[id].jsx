export function getStaticPaths() {
  return { paths: [{ params: { id: '1' } }], fallback: 'blocking' };
}

export function getStaticProps({ params }) {
  if (params.id === 'none') return { notFound: true };
  return { props: { id: params.id } };
}

export default function Old({ id }) {
  return <p>old {id}</p>;
}
