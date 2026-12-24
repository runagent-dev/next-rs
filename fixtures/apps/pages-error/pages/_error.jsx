// An error page with data: it cannot be rendered at build time.
function ErrorPage({ status, message }) {
  return <h1>{`${status}: ${message}`}</h1>;
}

ErrorPage.getInitialProps = ({ res, err }) => ({ status: res?.statusCode ?? 0, message: err?.message ?? 'no error' });

export default ErrorPage;
