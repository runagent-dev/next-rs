export function getServerSideProps({ params }) {
  return params.id[0] === 'none' ? { notFound: true } : { props: { id: params.id.join('/') } };
}

export default ({ id }) => <p>post {id}</p>;
