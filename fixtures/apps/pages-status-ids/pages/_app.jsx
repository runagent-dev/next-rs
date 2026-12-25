import App from 'next/app';

// So the build makes no file for the page for 404.
export default class extends App {
  static getInitialProps = (context) => App.getInitialProps(context);
}
