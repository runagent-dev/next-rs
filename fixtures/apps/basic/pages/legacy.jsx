export function getServerSideProps({ query, resolvedUrl }) {
  return { props: { query, resolvedUrl } };
}

export default function Legacy(props) {
  return <pre>{JSON.stringify(props)}</pre>;
}
