export const getServerSideProps = ({ query, req }) => ({ props: { query, from: req.headers['x-from-proxy'] ?? null } });

export default function Page(props) {
  return <pre>{JSON.stringify(props)}</pre>;
}
