export const getServerSideProps = ({ params, query }) => ({ props: { rest: params?.rest ?? null, query } });

export default (props) => <pre>{JSON.stringify(props)}</pre>;
