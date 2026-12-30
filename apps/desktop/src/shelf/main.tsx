import React from "react";
import ReactDOM from "react-dom/client";
import "../styles/globals.css";
import { ShelfApp } from "./ShelfApp";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <ShelfApp />
  </React.StrictMode>,
);
