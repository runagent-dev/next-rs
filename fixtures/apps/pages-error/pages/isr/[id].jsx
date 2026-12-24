export const getStaticPaths = () => ({ paths: ['/isr/1', { params: { id: 'é 1' } }, { params: { id: '[slug]' } }], fallback: false });
export const getStaticProps = ({ params }) => ({ props: { id: params.id, at: Date.now() }, revalidate: 3600 });

export default ({ id, at }) => <p>{`${id} built at ${at}`}</p>;
