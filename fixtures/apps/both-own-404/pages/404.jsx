export const getStaticProps = () => ({ props: { from: 'the pages folder' } });
export default ({ from }) => <p>404 of {from}</p>;
