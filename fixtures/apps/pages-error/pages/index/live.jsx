export const getServerSideProps = () => ({ props: { live: 'yes' } });

export default ({ live }) => <p>live {live}</p>;
