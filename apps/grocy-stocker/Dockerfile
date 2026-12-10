FROM node:26-alpine@sha256:86e5f875d14818ce8131f24a3e8936c20694140045b8f03b645e60534852424e
WORKDIR /app
RUN apk add --no-cache tesseract-ocr tesseract-ocr-data-eng
COPY package.json ./
COPY src ./src
COPY public ./public
USER node
EXPOSE 8080
CMD ["node", "src/index.js"]
