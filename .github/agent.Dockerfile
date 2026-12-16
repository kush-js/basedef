FROM scratch
ARG TARGETARCH
COPY --chmod=0755 basedef-${TARGETARCH} /basedef
ENTRYPOINT ["/basedef"]
CMD ["agent"]
