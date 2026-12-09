FROM node:26-alpine@sha256:469b7af34ee71964fd8bcf403bde015ef30415eda968e1f64ae6038c39a66c28
WORKDIR /app
RUN apk add --no-cache tesseract-ocr tesseract-ocr-data-eng
COPY package.json ./
COPY src ./src
COPY public ./public
USER node
EXPOSE 8080
CMD ["node", "src/index.js"]
