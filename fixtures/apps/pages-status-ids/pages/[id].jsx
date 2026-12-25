export const getStaticPaths = () => ({ paths: ['/404', '/500', '/1'], fallback: false });
export const getStaticProps = ({ params }) => ({ props: params });

export default ({ id }) => <p>number {id}</p>;
