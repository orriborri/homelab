FROM node:26-alpine@sha256:469b7af34ee71964fd8bcf403bde015ef30415eda968e1f64ae6038c39a66c28
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --omit=dev
COPY server server
COPY public public
USER 10000
EXPOSE 8080
CMD ["node", "server/index.js"]
